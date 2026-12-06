use chrono::{Datelike, FixedOffset, NaiveDate, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::tasks::{validate_settlement_date, TaskError, TaskStore};

const SECOND_MS: i64 = 1000;
const MAX_TIMESTAMP_MS: i64 = 253_402_300_799_999;
const MAX_SESSION_MS: i64 = 7 * 24 * 60 * 60 * SECOND_MS;
const GOAL_MS: i64 = 8 * 60 * 60 * SECOND_MS;
const SESSION_COLUMNS: &str =
    "id, mode, target_seconds, started_at_ms, ended_at_ms, completed, source, note";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum StudyMode {
    Stopwatch,
    Countdown,
}

impl StudyMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Stopwatch => "stopwatch",
            Self::Countdown => "countdown",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum StudySource {
    #[default]
    Timer,
    Manual,
    Edited,
}

impl StudySource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Timer => "timer",
            Self::Manual => "manual",
            Self::Edited => "edited",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StudySession {
    id: String,
    mode: StudyMode,
    target_seconds: Option<i64>,
    started_at_ms: i64,
    ended_at_ms: i64,
    completed: bool,
    // The ordinary timer-save endpoint cannot forge manual/edited provenance.
    #[serde(default, skip_deserializing)]
    source: StudySource,
    #[serde(default, skip_deserializing)]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StudyDaySession {
    #[serde(flatten)]
    session: StudySession,
    duration_seconds: i64,
    day_ms: i64,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StudyDay {
    total_ms: i64,
    sessions: Vec<StudyDaySession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActiveStudyStopwatch {
    pub session_id: String,
    pub started_at_ms: i64,
    pub last_heartbeat_ms: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StudyTrendDay {
    pub date: String,
    pub total_ms: i64,
    pub sessions: i64,
    pub goal_met: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StudyTrend {
    pub days: Vec<StudyTrendDay>,
    pub total_ms: i64,
    pub average_ms: i64,
    pub goal_days: i64,
    pub current_streak: i64,
}

fn validate_id(id: &str) -> Result<(), TaskError> {
    if id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err(TaskError::new("VALIDATION", "专注记录标识无效。"));
    }
    Ok(())
}

pub(crate) fn validate_target_seconds(seconds: i64) -> Result<(), TaskError> {
    if !(60..=28_800).contains(&seconds) || seconds % 60 != 0 {
        return Err(TaskError::new(
            "VALIDATION",
            "倒计时请输入 1 到 480 之间的整数分钟。",
        ));
    }
    Ok(())
}

impl StudySession {
    fn duration_ms(&self) -> i64 {
        self.ended_at_ms - self.started_at_ms
    }

    fn validate(&self) -> Result<(), TaskError> {
        validate_id(&self.id)?;
        validate_interval(self.started_at_ms, self.ended_at_ms, SECOND_MS)?;
        match (self.mode, self.target_seconds, self.completed) {
            (StudyMode::Stopwatch, None, true) => Ok(()),
            (StudyMode::Countdown, _, _) => Err(TaskError::new(
                "VALIDATION",
                "倒计时仅作提醒，不保存为学习记录。",
            )),
            _ => Err(TaskError::new("VALIDATION", "专注计时模式与目标时长不符。")),
        }
    }
}

fn read_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<StudySession> {
    let mode: String = row.get(1)?;
    let mode = match mode.as_str() {
        "stopwatch" => StudyMode::Stopwatch,
        "countdown" => StudyMode::Countdown,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let source: String = row.get(6)?;
    let source = match source.as_str() {
        "timer" => StudySource::Timer,
        "manual" => StudySource::Manual,
        "edited" => StudySource::Edited,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    Ok(StudySession {
        id: row.get(0)?,
        mode,
        target_seconds: row.get(2)?,
        started_at_ms: row.get(3)?,
        ended_at_ms: row.get(4)?,
        completed: row.get(5)?,
        source,
        note: row.get(7)?,
    })
}

fn validate_timestamp(timestamp: i64) -> Result<(), TaskError> {
    if !(0..=MAX_TIMESTAMP_MS).contains(&timestamp) || timestamp > Utc::now().timestamp_millis() {
        return Err(TaskError::new(
            "VALIDATION",
            "专注记录的时间无效，不能填写未来时间。",
        ));
    }
    Ok(())
}

fn validate_interval(start: i64, end: i64, minimum_ms: i64) -> Result<(), TaskError> {
    validate_timestamp(start)?;
    validate_timestamp(end)?;
    if end < start || end - start < minimum_ms || end - start > MAX_SESSION_MS {
        return Err(TaskError::new(
            "VALIDATION",
            "专注记录至少需要 1 秒，单条不能超过 7 天。",
        ));
    }
    Ok(())
}

fn normalize_note(note: Option<String>) -> Result<Option<String>, TaskError> {
    let note = note.unwrap_or_default().trim().to_owned();
    if note.chars().count() > 1_000
        || note
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(TaskError::new(
            "VALIDATION",
            "备注最多填写 1000 个字，不能包含特殊控制字符。",
        ));
    }
    Ok((!note.is_empty()).then_some(note))
}

fn read_session_by_id(
    connection: &Connection,
    id: &str,
) -> Result<Option<StudySession>, TaskError> {
    connection
        .query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM study_sessions WHERE id = ?1"),
            [id],
            read_session,
        )
        .optional()
        .map_err(|error| TaskError::storage("无法读取专注记录", error))
}

fn read_active(connection: &Connection) -> Result<Option<ActiveStudyStopwatch>, TaskError> {
    connection.query_row(
        "SELECT session_id, started_at_ms, last_heartbeat_ms FROM active_study_stopwatch WHERE id = 1",
        [], |row| Ok(ActiveStudyStopwatch {
            session_id: row.get(0)?, started_at_ms: row.get(1)?, last_heartbeat_ms: row.get(2)?,
        }),
    ).optional().map_err(|error| TaskError::storage("无法读取断点正计时", error))
}

fn check_overlap(
    connection: &Connection,
    id: &str,
    start: i64,
    end: i64,
    allow_own_active: bool,
) -> Result<(), TaskError> {
    let overlaps: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM study_sessions WHERE mode = 'stopwatch' AND id <> ?1 \
         AND started_at_ms < ?3 AND ended_at_ms > ?2)",
            params![id, start, end],
            |row| row.get(0),
        )
        .map_err(|error| TaskError::storage("无法检查专注时间冲突", error))?;
    if overlaps {
        return Err(TaskError::new(
            "CONFLICT",
            "这段时间与已有学习记录重叠，请调整起止时间。",
        ));
    }
    if let Some(active) = read_active(connection)? {
        // A running stopwatch owns its interval through the present, even if its
        // most recent heartbeat is old. Resolve it before adding an overlap.
        if end > active.started_at_ms && !(allow_own_active && active.session_id == id) {
            return Err(TaskError::new(
                "CONFLICT",
                "这段时间与正在运行的正计时重叠，请先结束或处理该计时。",
            ));
        }
    }
    Ok(())
}

fn insert_session(
    connection: &Connection,
    session: &StudySession,
    allow_own_active: bool,
) -> Result<(), TaskError> {
    session.validate()?;
    if let Some(existing) = read_session_by_id(connection, &session.id)? {
        return if existing == *session {
            Ok(())
        } else {
            Err(TaskError::new(
                "CONFLICT",
                "该专注记录已经保存，无法用其他时间覆盖。",
            ))
        };
    }
    check_overlap(
        connection,
        &session.id,
        session.started_at_ms,
        session.ended_at_ms,
        allow_own_active,
    )?;
    connection.execute(
        "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed, source, note) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![session.id, session.mode.as_str(), session.target_seconds, session.started_at_ms,
            session.ended_at_ms, session.completed, session.source.as_str(), session.note],
    ).map_err(|error| TaskError::storage("无法保存专注记录", error))?;
    Ok(())
}

fn beijing_day_bounds(date: &str) -> Result<(i64, i64), TaskError> {
    let invalid = || TaskError::new("VALIDATION", "请输入 YYYY-MM-DD 格式的有效北京时间日期。");
    validate_settlement_date(date).map_err(|_| invalid())?;
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| invalid())?;
    if !(1..=9999).contains(&date.year()) {
        return Err(invalid());
    }
    let midnight = date.and_hms_opt(0, 0, 0).ok_or_else(invalid)?;
    let beijing = FixedOffset::east_opt(8 * 60 * 60).expect("valid UTC+8 offset");
    let start = midnight
        .and_local_timezone(beijing)
        .single()
        .ok_or_else(invalid)?
        .timestamp_millis();
    Ok((start, start + 24 * 60 * 60 * SECOND_MS))
}

pub(crate) fn save_study_session(
    store: &TaskStore,
    mut session: StudySession,
) -> Result<(), TaskError> {
    session.source = StudySource::Timer;
    session.note = None;
    session.validate()?;
    store.with_connection(|connection| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始保存专注记录", error))?;
        if let Some(active) = read_active(&transaction)? {
            if active.session_id == session.id
                && (active.started_at_ms != session.started_at_ms
                    || session.ended_at_ms < active.last_heartbeat_ms)
            {
                return Err(TaskError::new(
                    "CONFLICT",
                    "正在运行的正计时已变化，请重新读取后结束。",
                ));
            }
        }
        insert_session(&transaction, &session, true)?;
        transaction
            .execute(
                "DELETE FROM active_study_stopwatch WHERE id = 1 AND session_id = ?1",
                [&session.id],
            )
            .map_err(|error| TaskError::storage("无法清除已保存的正计时", error))?;
        transaction
            .commit()
            .map_err(|error| TaskError::storage("无法提交专注记录", error))
    })
}

pub(crate) fn manual_study_session(
    store: &TaskStore,
    id: &str,
    started_at_ms: i64,
    ended_at_ms: i64,
    note: Option<String>,
) -> Result<StudySession, TaskError> {
    let session = StudySession {
        id: id.into(),
        mode: StudyMode::Stopwatch,
        target_seconds: None,
        started_at_ms,
        ended_at_ms,
        completed: true,
        source: StudySource::Manual,
        note: normalize_note(note)?,
    };
    session.validate()?;
    store.with_connection(|connection| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始补录学习记录", error))?;
        insert_session(&transaction, &session, false)?;
        transaction
            .commit()
            .map_err(|error| TaskError::storage("无法提交补录学习记录", error))?;
        Ok(session)
    })
}

pub(crate) fn edit_study_session(
    store: &TaskStore,
    id: &str,
    started_at_ms: i64,
    ended_at_ms: i64,
    note: Option<String>,
) -> Result<StudySession, TaskError> {
    validate_id(id)?;
    validate_interval(started_at_ms, ended_at_ms, SECOND_MS)?;
    let note = normalize_note(note)?;
    store.with_connection(|connection| {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始修改学习记录", error))?;
        let existing = read_session_by_id(&transaction, id)?
            .ok_or_else(|| TaskError::new("NOT_FOUND", "要修改的学习记录不存在。"))?;
        if existing.mode != StudyMode::Stopwatch {
            return Err(TaskError::new("VALIDATION", "倒计时仅作提醒，不能改为学习记录。"));
        }
        if existing.started_at_ms == started_at_ms && existing.ended_at_ms == ended_at_ms && existing.note == note {
            return Ok(existing);
        }
        check_overlap(&transaction, id, started_at_ms, ended_at_ms, false)?;
        let session = StudySession { started_at_ms, ended_at_ms, source: StudySource::Edited, note, ..existing };
        transaction.execute(
            "UPDATE study_sessions SET started_at_ms = ?2, ended_at_ms = ?3, source = 'edited', note = ?4 WHERE id = ?1",
            params![id, started_at_ms, ended_at_ms, session.note],
        ).map_err(|error| TaskError::storage("无法修改学习记录", error))?;
        transaction.commit().map_err(|error| TaskError::storage("无法提交学习记录修改", error))?;
        Ok(session)
    })
}

pub(crate) fn study_day(store: &TaskStore, date: &str) -> Result<StudyDay, TaskError> {
    let (day_start, day_end) = beijing_day_bounds(date)?;
    store.with_connection(|connection| {
        let mut statement = connection
            .prepare(
                &format!("SELECT {SESSION_COLUMNS} \
             FROM study_sessions WHERE mode = 'stopwatch' AND started_at_ms < ?2 AND ended_at_ms > ?1 \
             ORDER BY ended_at_ms DESC, id"),
            )
            .map_err(|error| TaskError::storage("无法读取专注明细", error))?;
        let rows = statement
            .query_map(params![day_start, day_end], read_session)
            .map_err(|error| TaskError::storage("无法读取专注明细", error))?;
        let mut day = StudyDay::default();
        for row in rows {
            let session = row.map_err(|error| TaskError::storage("无法读取专注记录", error))?;
            let day_ms = session.ended_at_ms.min(day_end) - session.started_at_ms.max(day_start);
            let duration_seconds = session.duration_ms() / SECOND_MS;
            day.total_ms += day_ms;
            day.sessions.push(StudyDaySession {
                session,
                duration_seconds,
                day_ms,
            });
        }
        Ok(day)
    })
}

pub(crate) fn delete_study_session(store: &TaskStore, id: &str) -> Result<(), TaskError> {
    validate_id(id)?;
    store.with_connection(|connection| {
        connection
            .execute("DELETE FROM study_sessions WHERE id = ?1", [id])
            .map_err(|error| TaskError::storage("无法删除专注记录", error))?;
        Ok(())
    })
}

pub(crate) fn start_active_stopwatch(
    store: &TaskStore,
    session_id: &str,
    started_at_ms: i64,
    now_ms: i64,
) -> Result<ActiveStudyStopwatch, TaskError> {
    validate_id(session_id)?;
    validate_interval(started_at_ms, now_ms, 0)?;
    store.with_connection(|connection| {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始正计时", error))?;
        if let Some(active) = read_active(&transaction)? {
            if active.session_id != session_id || active.started_at_ms != started_at_ms {
                return Err(TaskError::new("CONFLICT", "已有未结束的正计时，请先继续、结算或放弃它。"));
            }
            // A retried start is a read, never a reset of an existing heartbeat.
            return Ok(active);
        }
        if read_session_by_id(&transaction, session_id)?.is_some() {
            return Err(TaskError::new("CONFLICT", "该正计时已经保存，请开始新的一次计时。"));
        }
        check_overlap(&transaction, session_id, started_at_ms, now_ms.max(started_at_ms + 1), false)?;
        transaction.execute(
            "INSERT INTO active_study_stopwatch (id, session_id, started_at_ms, last_heartbeat_ms) VALUES (1, ?1, ?2, ?3)",
            params![session_id, started_at_ms, now_ms],
        ).map_err(|error| TaskError::storage("无法保存正在运行的正计时", error))?;
        transaction.commit().map_err(|error| TaskError::storage("无法提交正计时起点", error))?;
        Ok(ActiveStudyStopwatch { session_id: session_id.into(), started_at_ms, last_heartbeat_ms: now_ms })
    })
}

pub(crate) fn heartbeat_active_stopwatch(
    store: &TaskStore,
    session_id: &str,
    now_ms: i64,
) -> Result<ActiveStudyStopwatch, TaskError> {
    validate_id(session_id)?;
    validate_timestamp(now_ms)?;
    store.with_connection(|connection| {
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始刷新正计时", error))?;
        let mut active = read_active(&transaction)?
            .filter(|active| active.session_id == session_id)
            .ok_or_else(|| TaskError::new("NOT_FOUND", "正在运行的正计时不存在或已变化。"))?;
        validate_interval(active.started_at_ms, now_ms, 0)?;
        if now_ms <= active.last_heartbeat_ms { return Ok(active); }
        check_overlap(&transaction, session_id, active.started_at_ms, now_ms, true)?;
        transaction.execute(
            "UPDATE active_study_stopwatch SET last_heartbeat_ms = ?2 WHERE id = 1 AND session_id = ?1",
            params![session_id, now_ms],
        ).map_err(|error| TaskError::storage("无法刷新正计时心跳", error))?;
        transaction.commit().map_err(|error| TaskError::storage("无法提交正计时心跳", error))?;
        active.last_heartbeat_ms = now_ms;
        Ok(active)
    })
}

pub(crate) fn active_stopwatch(
    store: &TaskStore,
) -> Result<Option<ActiveStudyStopwatch>, TaskError> {
    store.with_connection(|connection| read_active(connection))
}

pub(crate) fn clear_active_stopwatch(store: &TaskStore, session_id: &str) -> Result<(), TaskError> {
    validate_id(session_id)?;
    store.with_connection(|connection| {
        connection
            .execute(
                "DELETE FROM active_study_stopwatch WHERE id = 1 AND session_id = ?1",
                [session_id],
            )
            .map_err(|error| TaskError::storage("无法清除断点正计时", error))?;
        Ok(())
    })
}

pub(crate) fn study_trend(
    store: &TaskStore,
    end_date: &str,
    day_count: i64,
) -> Result<StudyTrend, TaskError> {
    if !matches!(day_count, 7 | 30) {
        return Err(TaskError::new(
            "VALIDATION",
            "趋势周期只能是 7 天或 30 天。",
        ));
    }
    beijing_day_bounds(end_date)?;
    let end = NaiveDate::parse_from_str(end_date, "%Y-%m-%d")
        .map_err(|_| TaskError::new("VALIDATION", "日期无效。"))?;
    let first = end
        .checked_sub_signed(chrono::Duration::days(day_count - 1))
        .filter(|date| date.year() >= 1)
        .ok_or_else(|| TaskError::new("VALIDATION", "趋势开始日期超出有效范围。"))?;
    store.with_connection(|connection| {
        // One read transaction keeps the chart and the streak on one snapshot.
        let transaction = connection.transaction()
            .map_err(|error| TaskError::storage("无法读取学习趋势", error))?;
        let summary = |date: NaiveDate| -> Result<(i64, i64), TaskError> {
            let (start, finish) = beijing_day_bounds(&date.format("%Y-%m-%d").to_string())?;
            transaction.query_row(
                "SELECT COALESCE(SUM(MIN(ended_at_ms, ?2) - MAX(started_at_ms, ?1)), 0), COUNT(*) \
                 FROM study_sessions WHERE mode = 'stopwatch' AND started_at_ms < ?2 AND ended_at_ms > ?1",
                params![start, finish], |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(|error| TaskError::storage("无法汇总学习趋势", error))
        };
        let mut days = Vec::with_capacity(day_count as usize);
        for offset in 0..day_count {
            let date = first + chrono::Duration::days(offset);
            let (total_ms, sessions) = summary(date)?;
            days.push(StudyTrendDay { date: date.format("%Y-%m-%d").to_string(), total_ms, sessions, goal_met: total_ms >= GOAL_MS });
        }
        let total_ms = days.iter().map(|day| day.total_ms).sum();
        let goal_days = days.iter().filter(|day| day.goal_met).count() as i64;
        let mut current_streak = 0;
        let mut cursor = end;
        loop {
            if summary(cursor)?.0 < GOAL_MS { break; }
            current_streak += 1;
            let Some(previous) = cursor.pred_opt().filter(|date| date.year() >= 1) else { break; };
            cursor = previous;
        }
        Ok(StudyTrend { days, total_ms, average_ms: total_ms / day_count, goal_days, current_streak })
    })
}

pub(crate) fn settle_active_stopwatch(
    store: &TaskStore,
    session_id: &str,
) -> Result<Option<StudySession>, TaskError> {
    finish_active_stopwatch(store, session_id, None)
}

pub(crate) fn stop_active_stopwatch(
    store: &TaskStore,
    session_id: &str,
    ended_at_ms: i64,
) -> Result<Option<StudySession>, TaskError> {
    validate_timestamp(ended_at_ms)?;
    finish_active_stopwatch(store, session_id, Some(ended_at_ms))
}

fn finish_active_stopwatch(
    store: &TaskStore,
    session_id: &str,
    stopped_at_ms: Option<i64>,
) -> Result<Option<StudySession>, TaskError> {
    validate_id(session_id)?;
    store.with_connection(|connection| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| TaskError::storage("无法开始结算断点正计时", error))?;
        let active = read_active(&transaction)?.filter(|active| active.session_id == session_id);
        let Some(active) = active else {
            let existing = read_session_by_id(&transaction, session_id)?;
            if existing
                .as_ref()
                .is_some_and(|session| session.mode != StudyMode::Stopwatch)
            {
                return Err(TaskError::new(
                    "CONFLICT",
                    "该标识属于倒计时提醒，不能结算为学习记录。",
                ));
            }
            return Ok(existing);
        };
        let started_at_ms = active.started_at_ms;
        if stopped_at_ms.is_some_and(|end| end < started_at_ms) {
            return Err(TaskError::new(
                "VALIDATION",
                "正计时的结束时间不能早于开始时间。",
            ));
        }
        // A heartbeat already committed after the UI captured its stop time
        // cannot be lost. Crash recovery instead stops at the last heartbeat.
        let ended_at_ms = stopped_at_ms
            .unwrap_or(active.last_heartbeat_ms)
            .max(active.last_heartbeat_ms);
        validate_interval(started_at_ms, ended_at_ms, 0)?;
        if ended_at_ms - started_at_ms < SECOND_MS {
            transaction
                .execute(
                    "DELETE FROM active_study_stopwatch WHERE id = 1 AND session_id = ?1",
                    [session_id],
                )
                .map_err(|error| TaskError::storage("无法清除断点正计时", error))?;
            transaction
                .commit()
                .map_err(|error| TaskError::storage("无法提交断点处理", error))?;
            return Ok(None);
        }
        let session = StudySession {
            id: session_id.into(),
            mode: StudyMode::Stopwatch,
            target_seconds: None,
            started_at_ms,
            ended_at_ms,
            completed: true,
            source: StudySource::Timer,
            note: None,
        };
        insert_session(&transaction, &session, true)?;
        transaction
            .execute(
                "DELETE FROM active_study_stopwatch WHERE id = 1 AND session_id = ?1",
                [session_id],
            )
            .map_err(|error| TaskError::storage("无法清除断点正计时", error))?;
        transaction
            .commit()
            .map_err(|error| TaskError::storage("无法提交断点正计时", error))?;
        Ok(Some(session))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn isolated_store() -> (PathBuf, TaskStore) {
        let parent = PathBuf::from(
            env::var_os("EP09_TEST_DIR")
                .expect("EP09_TEST_DIR must be an isolated existing directory"),
        );
        assert!(parent.is_absolute() && parent.is_dir());
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = parent.join(format!("study-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        (directory, store)
    }

    fn timestamp(date_time: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(date_time)
            .unwrap()
            .timestamp_millis()
    }

    fn stopwatch(id: &str, started_at_ms: i64, ended_at_ms: i64) -> StudySession {
        StudySession {
            id: id.into(),
            mode: StudyMode::Stopwatch,
            target_seconds: None,
            started_at_ms,
            ended_at_ms,
            completed: true,
            source: StudySource::Timer,
            note: None,
        }
    }

    fn countdown_ids(store: &TaskStore) -> Vec<String> {
        store
            .with_connection(|connection| {
                let mut statement = connection
                    .prepare("SELECT id FROM study_sessions WHERE mode = 'countdown' ORDER BY id")
                    .unwrap();
                let rows = statement.query_map([], |row| row.get(0)).unwrap();
                Ok(rows.collect::<rusqlite::Result<_>>().unwrap())
            })
            .unwrap()
    }

    /// Seed a legacy countdown row directly so reads and backups can verify that
    /// historical alarm data is ignored for study totals and details.
    fn insert_legacy_countdown(store: &TaskStore, session: &StudySession) {
        assert_eq!(session.mode, StudyMode::Countdown);
        store
            .with_connection(|connection| {
                connection
                    .execute(
                        "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
                         VALUES (?1, 'countdown', ?2, ?3, ?4, ?5)",
                        params![
                            session.id,
                            session.target_seconds,
                            session.started_at_ms,
                            session.ended_at_ms,
                            session.completed,
                        ],
                    )
                    .map_err(|error| TaskError::storage("无法插入旧计时测试记录", error))?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn study_day_slices_beijing_midnight_without_losing_milliseconds() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-19T23:30:00.125+08:00");
        let end = timestamp("2026-11-20T00:20:00.775+08:00");
        let midnight = timestamp("2026-11-20T00:00:00+08:00");
        save_study_session(&store, stopwatch("crosses", start, end)).unwrap();
        insert_legacy_countdown(
            &store,
            &StudySession {
                id: "countdown-crosses".into(),
                mode: StudyMode::Countdown,
                target_seconds: Some(3_600),
                started_at_ms: timestamp("2026-11-19T23:30:00+08:00"),
                ended_at_ms: timestamp("2026-11-20T00:30:00+08:00"),
                completed: true,
                source: StudySource::Timer,
                note: None,
            },
        );
        let (_, boundary_store) = isolated_store();
        save_study_session(
            &boundary_store,
            stopwatch("ends-at-midnight", midnight - 1000, midnight),
        )
        .unwrap();
        save_study_session(
            &boundary_store,
            stopwatch("starts-at-midnight", midnight, midnight + 1000),
        )
        .unwrap();
        let yesterday = study_day(&store, "2026-11-19").unwrap();
        let today = study_day(&store, "2026-11-20").unwrap();
        assert_eq!(
            yesterday
                .sessions
                .iter()
                .map(|row| (row.session.id.as_str(), row.day_ms))
                .collect::<Vec<_>>(),
            [("crosses", 1_799_875)]
        );
        assert_eq!(
            today
                .sessions
                .iter()
                .map(|row| (row.session.id.as_str(), row.day_ms))
                .collect::<Vec<_>>(),
            [("crosses", 1_200_775)]
        );
        assert_eq!(yesterday.total_ms, 1_799_875);
        assert_eq!(today.total_ms, 1_200_775);
        assert_eq!(
            study_day(&boundary_store, "2026-11-19").unwrap().total_ms,
            1000
        );
        assert_eq!(
            study_day(&boundary_store, "2026-11-20").unwrap().total_ms,
            1000
        );
        assert_eq!(countdown_ids(&store), ["countdown-crosses"]);
        assert_eq!(
            today
                .sessions
                .iter()
                .find(|row| row.session.id == "crosses")
                .unwrap()
                .duration_seconds,
            3000
        );
        assert!(study_day(&store, "2026-11-18").unwrap().sessions.is_empty());
        assert_eq!(
            study_day(&store, "2026-02-29").unwrap_err().code,
            "VALIDATION"
        );
    }

    #[test]
    fn study_session_retries_safely_and_survives_reopening_and_backup_restore() {
        let (directory, store) = isolated_store();
        let start = timestamp("2026-11-20T09:00:00+08:00");
        let original = || stopwatch("retry", start, start + 1_234);
        save_study_session(&store, original()).unwrap();
        save_study_session(&store, original()).unwrap();
        assert_eq!(
            save_study_session(&store, stopwatch("retry", start, start + 2_000))
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        let completed = StudySession {
            id: "countdown-done".into(),
            mode: StudyMode::Countdown,
            target_seconds: Some(60),
            started_at_ms: start + 60_000,
            ended_at_ms: start + 120_000,
            completed: true,
            source: StudySource::Timer,
            note: None,
        };
        let stopped = StudySession {
            id: "countdown-stopped".into(),
            mode: StudyMode::Countdown,
            target_seconds: Some(60),
            started_at_ms: start + 120_000,
            ended_at_ms: start + 125_000,
            completed: false,
            source: StudySource::Timer,
            note: None,
        };
        insert_legacy_countdown(&store, &completed);
        insert_legacy_countdown(&store, &stopped);
        let reopened = TaskStore::open_at(&directory).unwrap();
        let day = study_day(&reopened, "2026-11-20").unwrap();
        assert_eq!(day.total_ms, 1_234);
        assert_eq!(day.sessions.len(), 1);
        assert_eq!(
            day.sessions
                .iter()
                .find(|row| row.session.id == "retry")
                .unwrap()
                .session,
            original()
        );
        let backup = directory.join("study-backup.sqlite3");
        crate::backup::create_backup(&directory, &backup).unwrap();
        delete_study_session(&reopened, "retry").unwrap();
        delete_study_session(&reopened, "retry").unwrap();
        let day_after_delete = study_day(&reopened, "2026-11-20").unwrap();
        assert_eq!(day_after_delete.total_ms, 0);
        assert!(day_after_delete.sessions.is_empty());
        crate::backup::restore_backup(&directory, &backup).unwrap();
        let restored = TaskStore::open_at(&directory).unwrap();
        let day = study_day(&restored, "2026-11-20").unwrap();
        assert_eq!(day.total_ms, 1_234);
        assert_eq!(day.sessions.len(), 1);
        assert_eq!(
            day.sessions
                .iter()
                .find(|row| row.session.id == "retry")
                .unwrap()
                .session,
            original()
        );
        assert_eq!(
            countdown_ids(&restored),
            ["countdown-done", "countdown-stopped"]
        );
    }

    #[test]
    fn save_rejects_countdowns_and_keeps_one_second_stopwatches() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-20T09:00:00+08:00");
        assert_eq!(
            save_study_session(&store, stopwatch("under", start, start + 999))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        let countdown = |id: &str, seconds: i64, elapsed_ms: i64, completed: bool| StudySession {
            id: id.into(),
            mode: StudyMode::Countdown,
            target_seconds: Some(seconds),
            started_at_ms: start,
            ended_at_ms: start + elapsed_ms,
            completed,
            source: StudySource::Timer,
            note: None,
        };
        for rejected in [
            countdown("short", 60, 999, false),
            countdown("too-long", 60, 60_001, true),
            countdown("wrong-completed", 60, 59_000, true),
            countdown("wrong-stopped", 60, 60_000, false),
        ] {
            assert_eq!(
                save_study_session(&store, rejected).unwrap_err().code,
                "VALIDATION"
            );
        }
        save_study_session(&store, stopwatch("one-second", start, start + 1_000)).unwrap();
        let day = study_day(&store, "2026-11-20").unwrap();
        assert_eq!(day.total_ms, 1_000);
        assert_eq!(day.sessions.len(), 1);
        assert!(countdown_ids(&store).is_empty());
    }

    #[test]
    fn notification_accepts_only_integer_minutes_within_the_countdown_range() {
        assert!(validate_target_seconds(60).is_ok());
        assert!(validate_target_seconds(28_800).is_ok());
        for invalid in [0, 59, 61, 28_860] {
            assert_eq!(
                validate_target_seconds(invalid).unwrap_err().code,
                "VALIDATION"
            );
        }
    }

    #[test]
    fn manual_and_edited_sessions_keep_metadata_and_reject_overlaps() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-10T09:00:00+08:00");
        let hour = 60 * 60 * SECOND_MS;
        let manual = manual_study_session(
            &store,
            "manual",
            start,
            start + hour,
            Some("  补录阅读  ".into()),
        )
        .unwrap();
        assert_eq!(manual.source, StudySource::Manual);
        assert_eq!(manual.note.as_deref(), Some("补录阅读"));
        assert_eq!(
            manual_study_session(
                &store,
                "manual",
                start,
                start + hour,
                Some("补录阅读".into())
            )
            .unwrap(),
            manual
        );
        // Adjacent intervals are valid; an actual overlap is not.
        save_study_session(
            &store,
            stopwatch("timer", start + 2 * hour, start + 3 * hour),
        )
        .unwrap();
        manual_study_session(&store, "adjacent", start + hour, start + 2 * hour, None).unwrap();
        assert_eq!(
            manual_study_session(
                &store,
                "overlap",
                start + hour - 1,
                start + hour + 1000,
                None
            )
            .unwrap_err()
            .code,
            "CONFLICT"
        );
        let edited = edit_study_session(
            &store,
            "manual",
            start + 1000,
            start + hour,
            Some("修正开始时间".into()),
        )
        .unwrap();
        assert_eq!(edited.source, StudySource::Edited);
        assert_eq!(
            edit_study_session(
                &store,
                "manual",
                start + 1000,
                start + hour,
                Some("修正开始时间".into())
            )
            .unwrap(),
            edited
        );
        assert_eq!(
            edit_study_session(&store, "manual", start, start + hour + 1, None)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            edit_study_session(&store, "missing", start, start + 1000, None)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        let day = study_day(&store, "2026-11-10").unwrap();
        let stored = &day
            .sessions
            .iter()
            .find(|row| row.session.id == "manual")
            .unwrap()
            .session;
        assert_eq!(*stored, edited);
        let output = serde_json::to_value(stored).unwrap();
        assert_eq!(output["source"], "edited");
        assert_eq!(output["note"], "修正开始时间");
        let forged: StudySession = serde_json::from_value(serde_json::json!({
            "id": "forged", "mode": "stopwatch", "targetSeconds": null,
            "startedAtMs": start - 2000, "endedAtMs": start - 1000,
            "completed": true, "source": "edited", "note": "伪造来源"
        }))
        .unwrap();
        save_study_session(&store, forged).unwrap();
        let actual = store
            .with_connection(|connection| read_session_by_id(connection, "forged"))
            .unwrap()
            .unwrap();
        assert_eq!(actual.source, StudySource::Timer);
        assert!(actual.note.is_none());
    }

    #[test]
    fn manual_intervals_enforce_bounds_future_and_note_validation() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-10-01T00:00:00+08:00");
        let future = Utc::now().timestamp_millis() + 60_000;
        for (id, begin, end) in [
            ("negative", -1, 1000),
            ("backwards", start + 1000, start),
            ("under-second", start, start + 999),
            ("over-seven-days", start, start + MAX_SESSION_MS + 1),
            ("future", future, future + 1000),
            ("overflow", 0, i64::MAX),
        ] {
            assert_eq!(
                manual_study_session(&store, id, begin, end, None)
                    .unwrap_err()
                    .code,
                "VALIDATION"
            );
        }
        assert_eq!(
            manual_study_session(&store, "bad-note", start, start + 1000, Some("a\0b".into()))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            manual_study_session(
                &store,
                "long-note",
                start,
                start + 1000,
                Some("字".repeat(1001))
            )
            .unwrap_err()
            .code,
            "VALIDATION"
        );
        let longest = manual_study_session(
            &store,
            "seven-days",
            start,
            start + MAX_SESSION_MS,
            Some(" \n ".into()),
        )
        .unwrap();
        assert!(longest.note.is_none());
        assert_eq!(
            edit_study_session(
                &store,
                "seven-days",
                start,
                start + MAX_SESSION_MS + 1,
                None
            )
            .unwrap_err()
            .code,
            "VALIDATION"
        );
        assert_eq!(
            study_day(&store, "0000-01-01").unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            study_day(&store, "2026-02-29").unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            study_trend(&store, "2026-11-18", 14).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            study_trend(&store, "0001-01-01", 7).unwrap_err().code,
            "VALIDATION"
        );
    }

    #[test]
    fn active_start_heartbeat_and_stop_are_monotonic_atomic_and_retry_safe() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-18T09:00:00+08:00");
        start_active_stopwatch(&store, "running", start, start).unwrap();
        let latest = heartbeat_active_stopwatch(&store, "running", start + 2000).unwrap();
        assert_eq!(
            start_active_stopwatch(&store, "running", start, start + 1000).unwrap(),
            latest
        );
        assert_eq!(
            heartbeat_active_stopwatch(&store, "running", start + 1000).unwrap(),
            latest
        );
        assert_eq!(
            start_active_stopwatch(&store, "different", start + 1000, start + 1000)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            start_active_stopwatch(&store, "running", start + 1, start + 1000)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            manual_study_session(
                &store,
                "manual-over-active",
                start + 5000,
                start + 6000,
                None
            )
            .unwrap_err()
            .code,
            "CONFLICT"
        );
        clear_active_stopwatch(&store, "unrelated").unwrap();
        assert_eq!(active_stopwatch(&store).unwrap(), Some(latest));
        // Simulate a heartbeat committed between capturing the UI stop time and
        // handling its request. Its confirmed time is not silently truncated.
        let saved = stop_active_stopwatch(&store, "running", start + 1500)
            .unwrap()
            .unwrap();
        assert_eq!(saved.ended_at_ms, start + 2000);
        assert!(active_stopwatch(&store).unwrap().is_none());
        assert_eq!(study_day(&store, "2026-11-18").unwrap().total_ms, 2000);
        assert_eq!(
            stop_active_stopwatch(&store, "running", start + 3000).unwrap(),
            Some(saved.clone())
        );
        assert_eq!(
            settle_active_stopwatch(&store, "running").unwrap(),
            Some(saved.clone())
        );
        save_study_session(&store, saved).unwrap();
        assert_eq!(study_day(&store, "2026-11-18").unwrap().sessions.len(), 1);
        assert_eq!(
            start_active_stopwatch(&store, "running", start, start)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
    }

    #[test]
    fn failed_stop_retains_active_and_settle_only_saves_last_confirmed_heartbeat() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-18T10:00:00+08:00");
        let active = start_active_stopwatch(&store, "recover", start, start + 2500).unwrap();
        assert_eq!(
            save_study_session(&store, stopwatch("recover", start - 1000, start + 3000))
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(active_stopwatch(&store).unwrap(), Some(active.clone()));
        assert_eq!(
            stop_active_stopwatch(&store, "recover", start - 1)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(active_stopwatch(&store).unwrap(), Some(active.clone()));
        // A legacy conflicting row must make settlement fail without deleting
        // the recovery point or overwriting the pre-existing saved record.
        store.with_connection(|connection| {
            connection.execute(
                "INSERT INTO study_sessions(id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
                 VALUES ('recover', 'stopwatch', NULL, ?1, ?2, 1)",
                params![start - 2000, start - 1000],
            ).unwrap();
            Ok(())
        }).unwrap();
        assert_eq!(
            settle_active_stopwatch(&store, "recover").unwrap_err().code,
            "CONFLICT"
        );
        assert_eq!(active_stopwatch(&store).unwrap(), Some(active));
        delete_study_session(&store, "recover").unwrap();
        assert!(settle_active_stopwatch(&store, "wrong-id")
            .unwrap()
            .is_none());
        let recovered = settle_active_stopwatch(&store, "recover").unwrap().unwrap();
        assert_eq!(recovered.started_at_ms, start);
        assert_eq!(recovered.ended_at_ms, start + 2500);
        assert!(active_stopwatch(&store).unwrap().is_none());
        start_active_stopwatch(&store, "accidental", start + 10_000, start + 10_500).unwrap();
        assert!(settle_active_stopwatch(&store, "accidental")
            .unwrap()
            .is_none());
        assert!(active_stopwatch(&store).unwrap().is_none());
        assert_eq!(study_day(&store, "2026-11-18").unwrap().sessions.len(), 1);
    }

    #[test]
    fn active_and_manual_metadata_survive_backup_restore() {
        let (directory, store) = isolated_store();
        let start = timestamp("2026-11-18T08:00:00+08:00");
        let manual = manual_study_session(
            &store,
            "untouched-manual",
            start - 120_000,
            start - 60_000,
            Some("保留补录来源".into()),
        )
        .unwrap();
        manual_study_session(
            &store,
            "manual-backup",
            start,
            start + 60_000,
            Some("阅读".into()),
        )
        .unwrap();
        let edited = edit_study_session(
            &store,
            "manual-backup",
            start,
            start + 90_000,
            Some("阅读校正".into()),
        )
        .unwrap();
        let active =
            start_active_stopwatch(&store, "active-backup", start + 120_000, start + 125_000)
                .unwrap();
        let backup = directory.join("study-v14-backup.sqlite3");
        crate::backup::create_backup(&directory, &backup).unwrap();
        clear_active_stopwatch(&store, "active-backup").unwrap();
        delete_study_session(&store, "manual-backup").unwrap();
        crate::backup::restore_backup(&directory, &backup).unwrap();
        let restored = TaskStore::open_at(&directory).unwrap();
        assert_eq!(active_stopwatch(&restored).unwrap(), Some(active));
        let day = study_day(&restored, "2026-11-18").unwrap();
        assert_eq!(day.sessions.len(), 2);
        assert_eq!(
            day.sessions
                .iter()
                .find(|row| row.session.id == "manual-backup")
                .unwrap()
                .session,
            edited
        );
        assert_eq!(
            day.sessions
                .iter()
                .find(|row| row.session.id == "untouched-manual")
                .unwrap()
                .session,
            manual
        );
        assert_eq!(day.total_ms, 150_000);
        assert_eq!(
            settle_active_stopwatch(&restored, "active-backup")
                .unwrap()
                .unwrap()
                .duration_ms(),
            5000
        );
    }

    #[test]
    fn failed_active_cleanup_rolls_back_the_insert_and_keeps_recovery_state() {
        let (_, store) = isolated_store();
        let start = timestamp("2026-11-18T12:00:00+08:00");
        let active = start_active_stopwatch(&store, "atomic", start, start + 2000).unwrap();
        store
            .with_connection(|connection| {
                connection.execute_batch(
                "CREATE TRIGGER study_test_fail_cleanup BEFORE DELETE ON active_study_stopwatch \
                 BEGIN SELECT RAISE(ABORT, 'isolated test cleanup failure'); END;",
            ).unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(
            stop_active_stopwatch(&store, "atomic", start + 3000)
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(active_stopwatch(&store).unwrap(), Some(active));
        assert!(study_day(&store, "2026-11-18").unwrap().sessions.is_empty());
        store
            .with_connection(|connection| {
                connection
                    .execute_batch("DROP TRIGGER study_test_fail_cleanup;")
                    .unwrap();
                Ok(())
            })
            .unwrap();
        assert!(stop_active_stopwatch(&store, "atomic", start + 3000)
            .unwrap()
            .is_some());
        assert!(active_stopwatch(&store).unwrap().is_none());
    }

    #[test]
    fn manual_midnight_edit_recalculates_seven_and_thirty_day_beijing_totals() {
        let (_, store) = isolated_store();
        manual_study_session(
            &store,
            "older-goal",
            timestamp("2026-11-01T08:00:00+08:00"),
            timestamp("2026-11-01T16:00:00+08:00"),
            None,
        )
        .unwrap();
        let start = timestamp("2026-11-17T23:30:00.125+08:00");
        let end = timestamp("2026-11-18T00:30:00.775+08:00");
        manual_study_session(&store, "manual-midnight", start, end, Some("跨午夜".into())).unwrap();
        let week = study_trend(&store, "2026-11-18", 7).unwrap();
        let month = study_trend(&store, "2026-11-18", 30).unwrap();
        assert_eq!(week.total_ms, 3_600_650);
        assert_eq!(week.average_ms, 3_600_650 / 7);
        assert_eq!((week.goal_days, week.current_streak), (0, 0));
        assert_eq!(month.total_ms, 32_400_650);
        assert_eq!(month.goal_days, 1);
        assert_eq!(week.days[5].date, "2026-11-17");
        assert_eq!(week.days[5].total_ms, 1_799_875);
        assert_eq!(week.days[6].date, "2026-11-18");
        assert_eq!(week.days[6].total_ms, 1_800_775);

        let edited = edit_study_session(
            &store,
            "manual-midnight",
            timestamp("2026-11-17T22:00:00.125+08:00"),
            timestamp("2026-11-18T00:15:00.775+08:00"),
            Some("修正跨日时间".into()),
        )
        .unwrap();
        assert_eq!(edited.source, StudySource::Edited);
        let previous = study_day(&store, "2026-11-17").unwrap();
        let current = study_day(&store, "2026-11-18").unwrap();
        assert_eq!(previous.total_ms, 7_199_875);
        assert_eq!(current.total_ms, 900_775);
        assert_eq!(previous.sessions[0].session, edited);
        assert_eq!(current.sessions[0].session, edited);
        for days in [7, 30] {
            let trend = study_trend(&store, "2026-11-18", days).unwrap();
            assert_eq!(trend.days[trend.days.len() - 2].total_ms, previous.total_ms);
            assert_eq!(trend.days.last().unwrap().total_ms, current.total_ms);
            assert_eq!(
                trend.total_ms,
                if days == 7 { 8_100_650 } else { 36_900_650 }
            );
        }
    }

    #[test]
    fn trend_streak_can_extend_beyond_both_display_windows_and_ignores_countdown() {
        let (_, store) = isolated_store();
        let end = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
        for offset in 0..40 {
            let date = end - chrono::Duration::days(offset);
            let start = timestamp(&format!("{}T08:00:00+08:00", date.format("%Y-%m-%d")));
            manual_study_session(
                &store,
                &format!("goal-{offset}"),
                start,
                start + GOAL_MS,
                None,
            )
            .unwrap();
        }
        let countdown_start = timestamp("2026-11-18T08:00:00+08:00");
        insert_legacy_countdown(
            &store,
            &StudySession {
                id: "legacy-reminder".into(),
                mode: StudyMode::Countdown,
                target_seconds: Some(60),
                started_at_ms: countdown_start,
                ended_at_ms: countdown_start + 60_000,
                completed: true,
                source: StudySource::Timer,
                note: None,
            },
        );
        for count in [7, 30] {
            let trend = study_trend(&store, "2026-11-18", count).unwrap();
            assert_eq!(trend.days.len(), count as usize);
            assert_eq!(trend.total_ms, count * GOAL_MS);
            assert_eq!(trend.average_ms, GOAL_MS);
            assert_eq!(trend.goal_days, count);
            assert_eq!(trend.current_streak, 40);
            assert!(trend
                .days
                .iter()
                .all(|day| day.goal_met && day.sessions == 1));
        }
        delete_study_session(&store, "goal-10").unwrap();
        assert_eq!(
            study_trend(&store, "2026-11-18", 7).unwrap().current_streak,
            10
        );
        delete_study_session(&store, "goal-0").unwrap();
        assert_eq!(
            study_trend(&store, "2026-11-18", 7).unwrap().current_streak,
            0
        );
    }
}
