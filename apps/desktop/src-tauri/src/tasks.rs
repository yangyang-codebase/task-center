use std::{
    fs,
    fs::OpenOptions,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, FixedOffset, Local, NaiveDate, TimeZone, Utc};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use serde::{Deserialize, Serialize};

use crate::local_time::{self, Candidates};

/// The application id the task-content database carries. `backup.rs` validates a
/// backup file against the same number, so it is shared rather than repeated.
pub(crate) const APPLICATION_ID: i64 = 1_413_697_108;
pub(crate) const SCHEMA_VERSION: i64 = 14;
/// The database file inside the data directory. F7 backup and restore work on the
/// same name, so it is shared as well.
pub(crate) const DATABASE_FILE_NAME: &str = "tasks.sqlite3";
const MIGRATION_001: &str = include_str!("../migrations/001-task-content.sql");
const MIGRATION_002: &str = include_str!("../migrations/002-archive.sql");
const MIGRATION_003: &str = include_str!("../migrations/003-notes.sql");
const MIGRATION_004: &str = include_str!("../migrations/004-settlement.sql");
const MIGRATION_005: &str = include_str!("../migrations/005-schedule.sql");
const MIGRATION_006: &str = include_str!("../migrations/006-block-key.sql");
const MIGRATION_007: &str = include_str!("../migrations/007-deadline.sql");
const MIGRATION_008: &str = include_str!("../migrations/008-reminders.sql");
const MIGRATION_009: &str = include_str!("../migrations/009-codex-access.sql");
const MIGRATION_010: &str = include_str!("../migrations/010-planned-prompts.sql");
const MIGRATION_011: &str = include_str!("../migrations/011-local-schedule-time.sql");
const MIGRATION_012: &str = include_str!("../migrations/012-task-trash.sql");
const MIGRATION_013: &str = include_str!("../migrations/013-study-sessions.sql");
const MIGRATION_014: &str = include_str!("../migrations/014-study-timer-enhancements.sql");
/// Forward-only migration chain for the task-content database, oldest first,
/// keyed by the `user_version` each file leaves behind: 001 creates the task
/// table, 002 adds the archive marker (EP23), 003 adds notes plus the
/// conversion marker (EP24) and 004 adds application metadata for the midnight
/// settlement watermark (EP25), 005 adds planned time blocks for the schedule
/// work (EP41), 006 adds their idempotency key, 007 adds one deadline date per
/// task (EP48) and 008 adds the A/B/C reminder mode plus the reminder events
/// that fired (EP56). 009 adds task-scoped Codex grants and progress facts;
/// 010 records the user's decisions for planned-task prompts.
/// A database is upgraded step by step from whatever version
/// it reports, so an old v1, v2 or v3 file reaches the current version in place.
/// The connectivity database in `storage.rs` has its own separate chain.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, MIGRATION_001),
    (2, MIGRATION_002),
    (3, MIGRATION_003),
    (4, MIGRATION_004),
    (5, MIGRATION_005),
    (6, MIGRATION_006),
    (7, MIGRATION_007),
    (8, MIGRATION_008),
    (9, MIGRATION_009),
    (10, MIGRATION_010),
    (11, MIGRATION_011),
    (12, MIGRATION_012),
    (13, MIGRATION_013),
    (14, MIGRATION_014),
];
const POOLS: [&str; 3] = ["todo", "today", "must"];
/// EP56 F11: A and B fire on the three natural dates before the deadline
/// (D-3, D-2, D-1), never on the deadline day itself and never after it.
const REMINDER_LEAD_DAYS: i64 = 3;
const SETTLEMENT_CANDIDATES_SQL: &str =
    "SELECT t.id, t.revision FROM tasks t \
     WHERE t.pool = 'today' AND t.progress < 100 \
       AND t.archived_at IS NULL AND t.converted_at IS NULL \
       AND EXISTS (SELECT 1 FROM task_blocks b WHERE b.task_id = t.id AND substr(b.end_at, 1, 10) < ?1) \
       AND NOT EXISTS (SELECT 1 FROM task_blocks b WHERE b.task_id = t.id AND substr(b.end_at, 1, 10) >= ?1)";
/// The outcomes a reminder event can be recorded with, from the design's state
/// machine. Validated here instead of in the table, like `pool`. EP58 adds
/// `shown-startup`: the reminder was surfaced by the background startup check
/// (the in-app banner is the carrier), which is distinct from a user-triggered
/// `delivered` event and is what the startup E2E asserts.
const REMINDER_OUTCOMES: [&str; 6] = [
    "pending",
    "delivered",
    "failed",
    "unknown",
    "missed",
    "shown-startup",
];

#[derive(Debug, Clone, Serialize)]
pub struct TaskError {
    pub code: &'static str,
    pub message: String,
}

impl TaskError {
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn storage(context: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        Self::new("STORAGE", format!("{context}：{error}"))
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub description: String,
    pub progress: i64,
    pub pool: String,
    pub revision: i64,
    /// `None` while the task is active; a UTC timestamp once it is archived.
    /// Archived tasks stay out of the three pools until they are restored.
    pub archived_at: Option<String>,
    /// `None` for an active task. A timestamp marks a read-only conversion
    /// record: identity, progress, pool and history stay as they were, but the
    /// record can no longer be written (see `ensure_active` and the triggers in
    /// `003-notes.sql`).
    pub converted_at: Option<String>,
}

/// One inspiration note. A note has no progress and belongs to no pool; only the
/// text the user typed is stored. `creation_key` stays internal: it is the
/// idempotency key of the task-to-note conversion that produced the note, and is
/// `NULL` for a note typed directly.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

/// The in-memory snapshot the interface takes when the user copies a card.
/// Passing it back on paste is what makes the copy reflect the values at
/// Ctrl+C time rather than whatever the source row holds when Ctrl+V arrives.
#[derive(Debug, Clone, Deserialize)]
pub struct CopySnapshot {
    pub title: String,
    pub description: String,
    pub progress: f64,
}

/// One midnight settlement run. `outcome` is `baseline` for the first run, which
/// only records the date, `settled` when the run processed a newer local date, and
/// `skipped` for a same-day repeat or a clock rollback. `missed_days` counts the
/// local dates that were skipped over; the run still settles only once (see
/// `settle`), so it is observability, not a record of per-day work.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Settlement {
    pub date: String,
    pub previous_date: Option<String>,
    pub outcome: String,
    pub moved: i64,
    pub kept: i64,
    pub missed_days: i64,
}

#[derive(Debug, Clone)]
pub struct TaskStore {
    path: PathBuf,
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        title: row.get(1)?,
        description: row.get(2)?,
        progress: row.get(3)?,
        pool: row.get(4)?,
        revision: row.get(5)?,
        archived_at: row.get(6)?,
        converted_at: row.get(7)?,
    })
}

fn note_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        title: row.get(1)?,
        body: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

/// EP41: one planned time block. A task may own several; the table is a superset
/// of the open D9 choice, so limiting a task to one block stays a command rule.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TaskBlock {
    pub id: String,
    pub task_id: String,
    pub start_at: String,
    pub end_at: String,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub elapsed_minutes: Option<i64>,
    pub start_occurrence: Option<String>,
    pub end_occurrence: Option<String>,
    pub occurrence_zone: Option<String>,
    /// Unresolved legacy or current-zone wall time; no instant was guessed.
    pub time_issue: Option<&'static str>,
    /// Read-only resolved instants for the Beijing-day board projection.
    pub start_utc_ms: Option<i64>,
    pub end_utc_ms: Option<i64>,
}

/// One pending decision for a task with one or more plans on a local date.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PlannedPrompt {
    pub task_id: String,
    pub title: String,
    pub revision: i64,
    pub block_count: i64,
}

fn block_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskBlock> {
    block_from_row_at(row, 0)
}

fn block_from_row_at(row: &rusqlite::Row<'_>, base: usize) -> rusqlite::Result<TaskBlock> {
    Ok(TaskBlock {
        id: row.get(base)?,
        task_id: row.get(base + 1)?,
        start_at: row.get(base + 2)?,
        end_at: row.get(base + 3)?,
        revision: row.get(base + 4)?,
        created_at: row.get(base + 5)?,
        updated_at: row.get(base + 6)?,
        elapsed_minutes: row.get(base + 7)?,
        start_occurrence: row.get(base + 8)?,
        end_occurrence: row.get(base + 9)?,
        occurrence_zone: row.get(base + 10)?,
        time_issue: None,
        start_utc_ms: None,
        end_utc_ms: None,
    })
}

fn project_block_in<Tz: TimeZone>(
    mut block: TaskBlock,
    zone: &Tz,
    zone_key: Option<&str>,
) -> TaskBlock {
    block.start_utc_ms = None;
    block.end_utc_ms = None;
    let Some(zone_key) = zone_key else {
        block.time_issue = Some("zone_unavailable");
        return block;
    };
    let Some(elapsed) = block.elapsed_minutes else {
        block.time_issue = Some("legacy_unresolved");
        return block;
    };
    let occurrence = match local_time::candidates_in(zone, &block.start_at) {
        Ok(Candidates::Unique(_)) => None,
        Ok(Candidates::Repeated(_, _)) if block.occurrence_zone.as_deref() == Some(zone_key) => {
            block.start_occurrence.clone()
        }
        Ok(Candidates::Repeated(_, _)) => {
            block.time_issue = Some("start_repeated");
            return block;
        }
        _ => {
            block.time_issue = Some("start_unavailable");
            return block;
        }
    };
    match local_time::project_in(zone, &block.start_at, occurrence.as_deref(), elapsed) {
        Ok(projected) => {
            block.start_utc_ms =
                local_time::resolve_in(zone, &block.start_at, occurrence.as_deref())
                    .ok()
                    .and_then(|resolved| resolved.timestamp.checked_mul(1000));
            block.end_utc_ms = block
                .start_utc_ms
                .and_then(|start| start.checked_add(elapsed * 60_000));
            block.start_occurrence = occurrence;
            block.end_at = projected.end_at;
            block.end_occurrence = projected.end_occurrence.map(str::to_string);
            // The returned occurrence labels describe this projection's zone;
            // the stored zone remains unchanged until the user edits the block.
            block.occurrence_zone = Some(zone_key.to_string());
        }
        Err(error) => {
            block.time_issue = Some(if error.code == "TIME_AMBIGUOUS" {
                "start_repeated"
            } else {
                "start_unavailable"
            });
        }
    }
    block
}

/// Existing wall times carry no fold choice. Only unique, valid endpoints may
/// be interpreted automatically; everything else remains unchanged for review.
fn backfill_legacy_schedule(transaction: &Transaction<'_>) -> Result<(), TaskError> {
    let zone = match local_time::current_zone_key() {
        Ok(value) => value,
        Err(_) => return Ok(()),
    };
    let rows = {
        let mut statement = transaction
            .prepare("SELECT id, start_at, end_at FROM task_blocks WHERE elapsed_minutes IS NULL")
            .map_err(|error| TaskError::storage("无法读取旧安排", error))?;
        let mapped = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| TaskError::storage("无法读取旧安排", error))?;
        mapped
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| TaskError::storage("无法读取旧安排", error))?
    };
    for (id, start, end) in rows {
        if let Ok(elapsed) = local_time::elapsed_in(&Local, &start, &end, None, None) {
            transaction.execute("UPDATE task_blocks SET elapsed_minutes = ?2 WHERE id = ?1 AND elapsed_minutes IS NULL", params![id, elapsed])
                .map_err(|error| TaskError::storage("无法迁移旧安排时长", error))?;
        }
    }
    if local_time::current_zone_key().ok().as_deref() != Some(zone.as_str()) {
        return Err(TaskError::new(
            "TIME_ZONE_CHANGED",
            "迁移安排时系统时区发生变化，请重新启动后重试。",
        ));
    }
    Ok(())
}

fn ensure_schedule_zone_stable(zone: &Option<String>) -> Result<(), TaskError> {
    if local_time::current_zone_key().ok() != *zone {
        return Err(TaskError::new(
            "TIME_ZONE_CHANGED",
            "系统时区已变化，请重新查看安排。",
        ));
    }
    Ok(())
}

fn block_overlaps_dates(block: &TaskBlock, first: &str, last: &str) -> bool {
    let Some(start) = block.start_at.get(..10) else {
        return false;
    };
    let Some(end) = block.end_at.get(..10) else {
        return false;
    };
    // An unresolved legacy block keeps its old strings; make it discoverable on
    // at least its start date without guessing a new end instant.
    let end = std::cmp::max(start, end);
    start <= last && end >= first
}

fn block_overlaps_day(block: &TaskBlock, date: &str) -> bool {
    if block.time_issue.is_some() || !block_overlaps_dates(block, date, date) {
        return false;
    }
    let start_date = block.start_at.get(..10).unwrap_or("");
    let end_date = block.end_at.get(..10).unwrap_or("");
    // An end at midnight belongs to the preceding date, not the new date.
    !(start_date < date && end_date == date && block.end_at.ends_with("T00:00"))
}

fn beijing_day_bounds_seconds(date: &str) -> Result<(i64, i64), TaskError> {
    validate_settlement_date(date)?;
    let day = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| TaskError::new("VALIDATION", "日期格式应为 YYYY-MM-DD。"))?;
    let start = day
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| TaskError::new("VALIDATION", "北京时间日期无效。"))?
        .and_local_timezone(FixedOffset::east_opt(8 * 60 * 60).expect("valid UTC+8 offset"))
        .single()
        .ok_or_else(|| TaskError::new("VALIDATION", "北京时间日期无效。"))?
        .timestamp();
    Ok((start, start + 24 * 60 * 60))
}

fn local_wall_at_timestamp(timestamp: i64) -> Result<(String, Option<String>), TaskError> {
    let utc = DateTime::<Utc>::from_timestamp(timestamp, 0)
        .ok_or_else(|| TaskError::new("VALIDATION", "时间块裁切时间超出支持范围。"))?;
    let wall = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        utc.with_timezone(&Local)
            .naive_local()
            .format("%Y-%m-%dT%H:%M")
            .to_string()
    }))
    .map_err(|_| TaskError::new("TIME_UNAVAILABLE", "无法转换时间块边界，请检查系统时区。"))?;
    let candidates = local_time::candidates_in(&Local, &wall)?;
    let occurrence = match candidates {
        Candidates::Unique(value) if value.timestamp == timestamp => None,
        Candidates::Repeated(first, _) if first.timestamp == timestamp => Some("first".to_string()),
        Candidates::Repeated(_, second) if second.timestamp == timestamp => {
            Some("second".to_string())
        }
        _ => {
            return Err(TaskError::new(
                "TIME_UNAVAILABLE",
                "无法可靠转换时间块边界，请检查系统时区。",
            ))
        }
    };
    Ok((wall, occurrence))
}

/// EP48: one deadline per task. Only a local calendar date is stored (D15-1);
/// the date means "before the end of that day", so there is no time of day and
/// no reminder state. `revision` increments on every change so the interface can
/// tell a fresh value from the one it rendered.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Deadline {
    pub task_id: String,
    pub deadline_date: String,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
}

fn deadline_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Deadline> {
    Ok(Deadline {
        task_id: row.get(0)?,
        deadline_date: row.get(1)?,
        revision: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
    })
}

/// EP56 F11: how a task asks to be reminded before its deadline. `A` fires on
/// each of the three natural dates before the deadline, `B` once per deadline,
/// and `C` never fires an active reminder (the window keeps showing the task).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ReminderMode {
    #[serde(rename = "A")]
    A,
    #[serde(rename = "B")]
    B,
    #[serde(rename = "C")]
    C,
}

impl ReminderMode {
    /// The reminder mode a task has before anything was chosen: in-app only, so
    /// a v7 deadline upgraded by migration 008 keeps its current behaviour.
    pub const DEFAULT: ReminderMode = ReminderMode::C;

    /// `None` for anything outside A/B/C; the store turns that into `VALIDATION`
    /// rather than storing an unknown mode.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "A" => Some(ReminderMode::A),
            "B" => Some(ReminderMode::B),
            "C" => Some(ReminderMode::C),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ReminderMode::A => "A",
            ReminderMode::B => "B",
            ReminderMode::C => "C",
        }
    }

    /// A and B are the two modes that produce an active reminder. C never does:
    /// it is the existing in-app deadline presentation.
    pub fn is_active(self) -> bool {
        matches!(self, ReminderMode::A | ReminderMode::B)
    }
}

/// Reads a mode column into the typed enum. The store only writes A/B/C, so a
/// failure here means the file was edited outside the application; the command
/// reports it as `STORAGE` instead of guessing a mode.
fn reminder_mode_from_row(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<ReminderMode> {
    let value: String = row.get(index)?;
    ReminderMode::parse(&value).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("未知提醒模式：{value}"),
            )),
        )
    })
}

/// The stored reminder choice for one task. `revision` moves on every save so the
/// interface can tell a fresh choice from the one it rendered.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReminderState {
    pub task_id: String,
    pub mode: ReminderMode,
    pub revision: i64,
    pub updated_at: String,
}

fn reminder_state_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReminderState> {
    Ok(ReminderState {
        task_id: row.get(0)?,
        mode: reminder_mode_from_row(row, 1)?,
        revision: row.get(2)?,
        updated_at: row.get(3)?,
    })
}

/// One reminder that actually fired. `due_date` is the deadline the decision was
/// made for and `fired_on` the local date it fired; both are local calendar dates.
/// `attempts` stays 1 in this batch: the retry state machine is a later batch.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReminderEvent {
    pub id: i64,
    pub task_id: String,
    pub mode: ReminderMode,
    pub due_date: String,
    pub fired_on: String,
    pub outcome: String,
    pub attempts: i64,
    pub created_at: String,
}

fn reminder_event_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReminderEvent> {
    Ok(ReminderEvent {
        id: row.get(0)?,
        task_id: row.get(1)?,
        mode: reminder_mode_from_row(row, 2)?,
        due_date: row.get(3)?,
        fired_on: row.get(4)?,
        outcome: row.get(5)?,
        attempts: row.get(6)?,
        created_at: row.get(7)?,
    })
}

/// A task the desktop side should remind about right now. `days_left` is the
/// calendar-day distance to the deadline (1..=3 by construction) so the caller
/// does not have to redo the date arithmetic.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DueReminder {
    pub task_id: String,
    pub title: String,
    pub mode: ReminderMode,
    pub days_left: i64,
    pub due_date: String,
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`). Local wall-clock minutes are built from it, so a block that
/// crosses a month or a year still has an exact duration.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn is_digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Strict `YYYY-MM-DD`: digits where digits belong and a real calendar day.
/// `2026-02-30`, `2025-02-29` and `+123-01-01` are rejected rather than
/// normalised, because the stored string is compared lexicographically by the
/// range query and a wrong day would silently land in the wrong window.
fn local_date_parts(value: &str) -> Option<(i64, i64, i64)> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !is_digits(&value[0..4]) || !is_digits(&value[5..7]) || !is_digits(&value[8..10]) {
        return None;
    }
    let year = value.get(0..4)?.parse::<i64>().ok()?;
    let month = value.get(5..7)?.parse::<i64>().ok()?;
    let day = value.get(8..10)?.parse::<i64>().ok()?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some((year, month, day))
}

#[cfg(test)]
fn local_minutes(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() != 16 || bytes[10] != b'T' || bytes[13] != b':' {
        return None;
    }
    if !is_digits(&value[11..13]) || !is_digits(&value[14..16]) {
        return None;
    }
    let (year, month, day) = local_date_parts(value.get(0..10)?)?;
    let hour = value.get(11..13)?.parse::<i64>().ok()?;
    let minute = value.get(14..16)?.parse::<i64>().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 1440 + hour * 60 + minute)
}

fn validate_content(title: &str, description: &str) -> Result<(), TaskError> {
    if title.trim().is_empty() {
        return Err(TaskError::new("VALIDATION", "请填写任务标题。"));
    }
    if title.contains('\0') || description.contains('\0') {
        return Err(TaskError::new("VALIDATION", "标题和描述不能包含空字符。"));
    }
    Ok(())
}

/// Notes reuse the task text rules, but an empty body is legal: a one-line idea
/// is a title with nothing after it, and converting a task with an empty
/// description back to a note must not invent content.
fn validate_note_content(title: &str, body: &str) -> Result<(), TaskError> {
    if title.trim().is_empty() {
        return Err(TaskError::new("VALIDATION", "请填写灵感标题。"));
    }
    if title.contains('\0') || body.contains('\0') {
        return Err(TaskError::new(
            "VALIDATION",
            "灵感标题和正文不能包含空字符。",
        ));
    }
    Ok(())
}

/// The single write guard for conversion records. Every existing write path calls
/// it right after reading the row, so a read-only record gets a `VALIDATION`
/// answer instead of the trigger's technical `STORAGE` error.
fn ensure_active(task: &Task) -> Result<(), TaskError> {
    if task.converted_at.is_some() {
        return Err(TaskError::new(
            "VALIDATION",
            "该任务已转为只读转换记录，不能再修改。",
        ));
    }
    Ok(())
}

pub(crate) fn ensure_not_trashed(connection: &Connection, id: &str) -> Result<(), TaskError> {
    let trashed: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM task_trash WHERE task_id = ?1)",
            [id],
            |row| row.get(0),
        )
        .map_err(|e| TaskError::storage("无法检查回收站", e))?;
    if trashed {
        return Err(TaskError::new("VALIDATION", "任务在回收站中，请先恢复。"));
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<(), TaskError> {
    if key.is_empty()
        || key.len() > 128
        || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(TaskError::new(
            "VALIDATION",
            "提交标识无效，请重新打开表单后重试。",
        ));
    }
    Ok(())
}

fn validate_pool(pool: &str) -> Result<(), TaskError> {
    if !POOLS.iter().any(|known| *known == pool) {
        return Err(TaskError::new(
            "VALIDATION",
            "目标池无效：只支持待办、今日或必做。",
        ));
    }
    Ok(())
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// A settlement boundary is a local calendar date in `YYYY-MM-DD` form. The shape
/// is checked byte by byte and the calendar is checked for real: lexical order is
/// then date order, so the watermark comparison needs no parsing.
pub(crate) fn validate_settlement_date(value: &str) -> Result<(), TaskError> {
    let invalid = || TaskError::new("VALIDATION", "日期必须是 YYYY-MM-DD 格式的有效本地日期。");
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(invalid());
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| index != 4 && index != 7 && !byte.is_ascii_digit())
    {
        return Err(invalid());
    }
    let year: i64 = value[0..4].parse().map_err(|_| invalid())?;
    let month: i64 = value[5..7].parse().map_err(|_| invalid())?;
    let day: i64 = value[8..10].parse().map_err(|_| invalid())?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return Err(invalid());
    }
    Ok(())
}

/// The only place the store reads the wall clock. SQLite's `localtime` modifier
/// uses the same OS local time zone the user sees and needs no date dependency,
/// so the startup path and `settle_now` share one date source.
pub fn local_today() -> Result<String, TaskError> {
    let connection =
        Connection::open_in_memory().map_err(|e| TaskError::storage("无法读取本地日期", e))?;
    let today: String = connection
        .query_row("SELECT date('now', 'localtime')", [], |row| row.get(0))
        .map_err(|e| TaskError::storage("无法读取本地日期", e))?;
    validate_settlement_date(&today)?;
    Ok(today)
}

/// JSON numbers arrive as floating point values, so the command boundary rejects
/// fractional, non-finite and out-of-range percentages as `VALIDATION` before the
/// integer-only store is reached.
pub(crate) fn progress_from_number(value: f64) -> Result<i64, TaskError> {
    if !value.is_finite() || value.fract() != 0.0 || !(0.0..=100.0).contains(&value) {
        return Err(TaskError::new(
            "VALIDATION",
            "进度必须是 0 到 100 之间的整数。",
        ));
    }
    Ok(value as i64)
}

fn validate_progress(progress: i64) -> Result<(), TaskError> {
    if !(0..=100).contains(&progress) {
        return Err(TaskError::new(
            "VALIDATION",
            "进度必须是 0 到 100 之间的整数。",
        ));
    }
    Ok(())
}

/// The common progress write used by the UI and the authorized Codex path.
/// The caller owns the transaction, allowing authorization and idempotency to
/// be checked atomically with exactly the same validation and update rules.
pub(crate) fn set_progress_in(
    transaction: &Transaction<'_>,
    id: &str,
    expected_revision: i64,
    progress: i64,
) -> Result<(Task, bool), TaskError> {
    validate_progress(progress)?;
    if id.is_empty() || expected_revision < 1 {
        return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
    }
    let current: Option<Task> = transaction.query_row(
        "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
        [id], task_from_row,
    ).optional().map_err(|error| TaskError::storage("无法读取要更新进度的任务", error))?;
    let current =
        current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
    ensure_active(&current)?;
    ensure_not_trashed(&transaction, &current.id)?;
    if current.revision != expected_revision {
        return Err(TaskError::new(
            "CONFLICT",
            "任务已被更新，本次进度未保存。请重新查看最新进度。",
        ));
    }
    if current.progress == progress {
        return Ok((current, false));
    }
    let revision = current
        .revision
        .checked_add(1)
        .ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
    let changed = transaction.execute(
        "UPDATE tasks SET progress = ?1, revision = ?2, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?3 AND revision = ?4",
        params![progress, revision, id, expected_revision],
    ).map_err(|error| TaskError::storage("无法保存任务进度", error))?;
    if changed != 1 {
        return Err(TaskError::new(
            "CONFLICT",
            "任务已被更新，本次进度未保存。请重新查看最新进度。",
        ));
    }
    Ok((
        Task {
            progress,
            revision,
            ..current
        },
        true,
    ))
}

pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

impl TaskStore {
    /// The directory must already exist. A new file is initialized with every
    /// migration; an existing v1 content database is upgraded in place. Any other
    /// version or a foreign application id is rejected without writing.
    pub fn open_at(directory: &Path) -> Result<Self, TaskError> {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(TaskError::new(
                "STORAGE",
                "任务数据目录必须是已存在的绝对路径。",
            ));
        }
        // F7: a restore that was interrupted between its two renames leaves the
        // previous database beside the missing live file. Put it back before a fresh,
        // empty database is created in its place.
        crate::backup::recover_interrupted_restore(directory)?;
        let path = directory.join(DATABASE_FILE_NAME);
        let created = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                drop(file);
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(error) => {
                return Err(TaskError::storage(
                    &format!("无法创建任务数据库 {}：{}", path.display(), error),
                    error,
                ))
            }
        };
        let store = Self { path };
        if created {
            store.initialize_new()?;
        } else {
            store.open_existing()?;
        }
        Ok(store)
    }

    fn ensure_regular_file(&self) -> Result<(), TaskError> {
        let metadata = fs::symlink_metadata(&self.path)
            .map_err(|e| TaskError::storage("无法检查任务数据库", e))?;
        if is_reparse_point(&metadata) || !metadata.is_file() {
            return Err(TaskError::new(
                "STORAGE",
                "任务数据库不是普通文件，未进行写入。",
            ));
        }
        Ok(())
    }

    fn initialize_new(&self) -> Result<(), TaskError> {
        self.ensure_regular_file()?;
        let mut connection =
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|e| TaskError::storage("无法打开新任务数据库", e))?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|e| TaskError::storage("无法设置数据库约束", e))?;
        Self::apply_migrations(&mut connection, MIGRATIONS, SCHEMA_VERSION)?;
        let verified = Self::verify_identity(&connection);
        let closed = connection
            .close()
            .map_err(|(_, e)| TaskError::storage("无法关闭初始化连接", e));
        match (verified, closed) {
            (Err(error), _) | (Ok(_), Err(error)) => Err(error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    /// Runs every pending migration inside one `BEGIN IMMEDIATE` transaction, then
    /// requires the database to report the target version. A failure rolls the whole
    /// batch back and leaves the file at its previous version.
    fn apply_migrations(
        connection: &mut Connection,
        migrations: &[(i64, &str)],
        target_version: i64,
    ) -> Result<(), TaskError> {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| TaskError::storage("无法开始数据库迁移", e))?;
        Self::apply_migrations_in(&transaction, migrations, target_version)?;
        transaction
            .commit()
            .map_err(|e| TaskError::storage("无法提交数据库迁移", e))
    }

    fn apply_migrations_in(
        transaction: &rusqlite::Transaction<'_>,
        migrations: &[(i64, &str)],
        target_version: i64,
    ) -> Result<(), TaskError> {
        let current: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| TaskError::storage("无法读取数据库版本", e))?;
        for (version, sql) in migrations.iter().filter(|(version, _)| *version > current) {
            transaction
                .execute_batch(sql)
                .map_err(|e| TaskError::storage(format!("应用数据库迁移 {version} 失败"), e))?;
        }
        if current < 11
            && target_version >= 11
            && migrations.iter().any(|(version, _)| *version == 11)
        {
            backfill_legacy_schedule(transaction)?;
        }
        let version: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| TaskError::storage("无法复核数据库版本", e))?;
        if version != target_version {
            return Err(TaskError::new(
                "STORAGE",
                "任务数据库迁移未达到目标版本，未进行写入。",
            ));
        }
        Ok(())
    }

    /// Test the real upgrade chain on a private restore candidate. Even success
    /// rolls back, so restore keeps its existing old-version/report semantics.
    /// Never call this on the live database or on the user's backup source.
    pub(crate) fn verify_staged_upgrade(path: &Path) -> Result<(), TaskError> {
        let mut connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|error| TaskError::storage("无法打开恢复候选以检查升级", error))?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|error| TaskError::storage("无法设置恢复候选的数据库约束", error))?;
        let result = (|| {
            let (application_id, version) = Self::read_identity(&connection)?;
            if application_id != APPLICATION_ID
                || !MIGRATIONS.iter().any(|(known, _)| *known == version)
            {
                return Err(TaskError::new("STORAGE", "恢复候选的数据库版本无法升级。"));
            }
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法开始恢复候选升级检查", error))?;
            Self::apply_migrations_in(&transaction, MIGRATIONS, SCHEMA_VERSION)?;
            Self::verify_identity(&transaction)?;
            transaction
                .rollback()
                .map_err(|error| TaskError::storage("无法回滚恢复候选升级检查", error))
        })();
        let closed = connection
            .close()
            .map_err(|(_, error)| TaskError::storage("无法关闭恢复候选升级检查连接", error));
        result.and(closed)
    }

    fn read_identity(connection: &Connection) -> Result<(i64, i64), TaskError> {
        let app_id: i64 = connection
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .map_err(|e| TaskError::storage("无法识别任务数据库", e))?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|e| TaskError::storage("无法识别任务数据库版本", e))?;
        Ok((app_id, version))
    }

    fn verify_identity(connection: &Connection) -> Result<(), TaskError> {
        let (app_id, version) = Self::read_identity(connection)?;
        if app_id != APPLICATION_ID || version != SCHEMA_VERSION {
            return Err(TaskError::new(
                "STORAGE",
                "现有数据库不属于此任务数据版本，未进行写入。",
            ));
        }
        Ok(())
    }

    /// Reads the identity read-only first. A database at a version this build
    /// ships (1 or 2) is upgraded to `SCHEMA_VERSION`; every other version or a
    /// foreign application id is refused without writing.
    fn open_existing(&self) -> Result<(), TaskError> {
        self.ensure_regular_file()?;
        let (app_id, version) = {
            let connection =
                Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .map_err(|e| TaskError::storage("无法读取现有任务数据库", e))?;
            let identity = Self::read_identity(&connection);
            let closed = connection
                .close()
                .map_err(|(_, e)| TaskError::storage("无法关闭检查连接", e));
            match (identity, closed) {
                (Err(error), _) | (Ok(_), Err(error)) => return Err(error),
                (Ok(identity), Ok(())) => identity,
            }
        };
        if app_id != APPLICATION_ID {
            return Err(TaskError::new(
                "STORAGE",
                "现有数据库不属于此任务数据版本，未进行写入。",
            ));
        }
        if version == SCHEMA_VERSION {
            return Ok(());
        }
        if !MIGRATIONS.iter().any(|(known, _)| *known == version) {
            return Err(TaskError::new(
                "STORAGE",
                "现有数据库不属于此任务数据版本，未进行写入。",
            ));
        }
        self.upgrade_existing()
    }

    /// Applies every migration above the version the file reports inside one
    /// `BEGIN IMMEDIATE` transaction; a failure rolls the whole step back and
    /// leaves the file at its previous version.
    fn upgrade_existing(&self) -> Result<(), TaskError> {
        self.ensure_regular_file()?;
        let mut connection =
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|e| TaskError::storage("无法打开待升级任务数据库", e))?;
        connection
            .busy_timeout(Duration::from_secs(3))
            .map_err(|e| TaskError::storage("无法设置数据库等待时间", e))?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|e| TaskError::storage("无法设置数据库约束", e))?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| TaskError::storage("无法开始数据库升级", e))?;
        // Re-read inside the write transaction: another instance may have upgraded
        // the file between the read-only identity check and this lock.
        let (app_id, version) = Self::read_identity(&transaction)?;
        if app_id != APPLICATION_ID
            || (version != SCHEMA_VERSION && !MIGRATIONS.iter().any(|(known, _)| *known == version))
        {
            return Err(TaskError::new(
                "STORAGE",
                "现有数据库不属于此任务数据版本，未进行写入。",
            ));
        }
        if version != SCHEMA_VERSION {
            Self::apply_migrations_in(&transaction, MIGRATIONS, SCHEMA_VERSION)?;
        }
        transaction
            .commit()
            .map_err(|e| TaskError::storage("无法提交数据库升级", e))?;
        connection
            .close()
            .map_err(|(_, e)| TaskError::storage("无法关闭升级连接", e))?;
        Ok(())
    }

    fn verify_existing(&self) -> Result<(), TaskError> {
        self.ensure_regular_file()?;
        let connection = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| TaskError::storage("无法读取现有任务数据库", e))?;
        let result = Self::verify_identity(&connection);
        let closed = connection
            .close()
            .map_err(|(_, e)| TaskError::storage("无法关闭检查连接", e));
        result.and(closed)
    }

    pub(crate) fn with_connection<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T, TaskError>,
    ) -> Result<T, TaskError> {
        // F7: a restore replaces the whole file, so every read and write holds the
        // operation lock and is refused with `RESTORE_IN_PROGRESS` while it runs.
        let _operation = crate::backup::acquire_operation(&self.path)?;
        self.verify_existing()?;
        let mut connection =
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|e| TaskError::storage("无法打开任务数据库", e))?;
        let result = (|| {
            Self::verify_identity(&connection)?;
            connection
                .busy_timeout(Duration::from_secs(3))
                .map_err(|e| TaskError::storage("无法设置数据库等待时间", e))?;
            connection
                .pragma_update(None, "foreign_keys", true)
                .map_err(|e| TaskError::storage("无法设置数据库约束", e))?;
            operation(&mut connection)
        })();
        let closed = connection
            .close()
            .map_err(|(_, e)| TaskError::storage("无法关闭任务数据库连接", e));
        match (result, closed) {
            (Err(error), _) | (Ok(_), Err(error)) => Err(error),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    /// Returns every active task of all three pools, newest creation first. Archived
    /// tasks and read-only conversion records are hidden here and only returned by
    /// `list_archived` and `list_converted`. Pools are only changed through
    /// `move_to`, which rejects values outside `POOLS`.
    pub fn list(&self) -> Result<Vec<Task>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks \
                 WHERE archived_at IS NULL AND converted_at IS NULL ORDER BY created_at DESC, rowid DESC"
            ).map_err(|e| TaskError::storage("无法读取任务", e))?;
            let rows = statement.query_map([], task_from_row).map_err(|e| TaskError::storage("无法读取任务", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| TaskError::storage("无法读取任务", e))
        })
    }

    /// Returns the archived tasks newest archive first, including their last pool,
    /// progress and archive timestamp.
    pub fn list_archived(&self) -> Result<Vec<Task>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks \
                 WHERE archived_at IS NOT NULL AND id NOT IN (SELECT task_id FROM task_trash) ORDER BY archived_at DESC, rowid DESC"
            ).map_err(|e| TaskError::storage("无法读取归档任务", e))?;
            let rows = statement.query_map([], task_from_row).map_err(|e| TaskError::storage("无法读取归档任务", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| TaskError::storage("无法读取归档任务", e))
        })
    }

    /// Archives a task without changing its pool, progress or history. Repeating the
    /// call with the revision returned by the first archive is a no-op; an outdated
    /// revision is a conflict.
    pub fn archive(&self, id: &str, expected_revision: i64) -> Result<Task, TaskError> {
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始归档任务", e))?;
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要归档的任务", e))?;
            let current = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&current)?;
            ensure_not_trashed(&transaction, &current.id)?;
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已被更新，本次归档未执行。请刷新后重试。"));
            }
            if current.archived_at.is_some() {
                transaction.commit().map_err(|e| TaskError::storage("无法结束归档检查", e))?;
                return Ok(current);
            }
            let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
            let changed = transaction.execute(
                "UPDATE tasks SET archived_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), revision = ?1, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE id = ?2 AND revision = ?3 AND archived_at IS NULL",
                params![revision, id, expected_revision],
            ).map_err(|e| TaskError::storage("无法保存任务归档", e))?;
            if changed != 1 { return Err(TaskError::new("CONFLICT", "任务已被更新，本次归档未执行。请刷新后重试。")); }
            let archived_at: String = transaction.query_row(
                "SELECT archived_at FROM tasks WHERE id = ?1", [id], |row| row.get(0),
            ).map_err(|e| TaskError::storage("无法读取归档时间", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务归档", e))?;
            Ok(Task { archived_at: Some(archived_at), revision, ..current })
        })
    }

    pub fn list_trash(&self) -> Result<Vec<Task>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks \
                 WHERE id IN (SELECT task_id FROM task_trash) ORDER BY archived_at DESC, rowid DESC"
            ).map_err(|e| TaskError::storage("无法读取回收站", e))?;
            let rows = statement.query_map([], task_from_row).map_err(|e| TaskError::storage("无法读取回收站", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| TaskError::storage("无法读取回收站", e))
        })
    }

    /// Keep identity and dependent data, revoke external write access, and move
    /// the task out of all active views atomically. An identical retry is safe.
    pub fn trash(&self, id: &str, expected_revision: i64) -> Result<Task, TaskError> {
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始删除任务", e))?;
            let current = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取任务", e))?
                .ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&current)?;
            let trashed: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_trash WHERE task_id = ?1)", [id], |row| row.get(0),
            ).map_err(|e| TaskError::storage("无法检查回收站", e))?;
            if trashed {
                return Ok(current);
            }
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已被更新，本次删除未执行。请刷新后重试。"));
            }
            let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
            transaction.execute(
                "UPDATE tasks SET archived_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), revision = ?2, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?1 AND revision = ?3",
                params![id, revision, expected_revision],
            ).map_err(|e| TaskError::storage("无法删除任务", e))?;
            transaction.execute("INSERT INTO task_trash (task_id) VALUES (?1)", [id])
                .map_err(|e| TaskError::storage("无法放入回收站", e))?;
            transaction.execute("DELETE FROM codex_grants WHERE task_id = ?1", [id])
                .map_err(|e| TaskError::storage("无法撤销任务授权", e))?;
            let result = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).map_err(|e| TaskError::storage("无法核对删除结果", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交删除任务", e))?;
            Ok(result)
        })
    }

    /// Restores an archived task to the todo pool, keeping the newest progress and all
    /// history. Restoring a task that is not archived is a validation error rather than
    /// a silent move; a stale revision is a conflict.
    pub fn restore(&self, id: &str, expected_revision: i64) -> Result<Task, TaskError> {
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始恢复任务", e))?;
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要恢复的任务", e))?;
            let current = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已被更新，本次恢复未执行。请刷新后重试。"));
            }
            if current.archived_at.is_none() {
                return Err(TaskError::new("VALIDATION", "任务未归档，无需恢复。"));
            }
            transaction.execute("DELETE FROM task_trash WHERE task_id = ?1", [id])
                .map_err(|e| TaskError::storage("无法恢复回收站任务", e))?;
            let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
            let changed = transaction.execute(
                "UPDATE tasks SET pool = 'todo', archived_at = NULL, revision = ?1, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE id = ?2 AND revision = ?3 AND archived_at IS NOT NULL",
                params![revision, id, expected_revision],
            ).map_err(|e| TaskError::storage("无法保存任务恢复", e))?;
            if changed != 1 { return Err(TaskError::new("CONFLICT", "任务已被更新，本次恢复未执行。请刷新后重试。")); }
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务恢复", e))?;
            Ok(Task { pool: "todo".into(), archived_at: None, revision, ..current })
        })
    }

    /// Returns the read-only conversion records only, newest conversion first.
    pub fn list_converted(&self) -> Result<Vec<Task>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks \
                 WHERE converted_at IS NOT NULL ORDER BY converted_at DESC, rowid DESC"
            ).map_err(|e| TaskError::storage("无法读取转换记录", e))?;
            let rows = statement.query_map([], task_from_row).map_err(|e| TaskError::storage("无法读取转换记录", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| TaskError::storage("无法读取转换记录", e))
        })
    }

    /// Keeps the creation idempotency key usable after the task left the active
    /// pools, so a retried create request returns the existing task instead of a
    /// duplicate. Conversion records are deliberately not filtered here: a task
    /// created by a conversion must still answer its original request key after it
    /// later becomes a read-only record, otherwise the caller would create it again.
    pub fn find_creation(&self, key: &str) -> Result<Option<Task>, TaskError> {
        validate_key(key)?;
        self.with_connection(|connection| {
            connection.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE creation_key = ?1",
                [key], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法核对创建结果", e))
        })
    }

    pub fn create(&self, key: &str, title: &str, description: &str) -> Result<Task, TaskError> {
        validate_key(key)?;
        validate_content(title, description)?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始创建任务", e))?;
            let existing: Option<(Task, String, String)> = transaction.query_row(
                "SELECT t.id, t.title, t.description, t.progress, t.pool, t.revision, t.archived_at, t.converted_at, h.title, h.description \
                 FROM tasks t JOIN task_history h ON h.task_id = t.id AND h.revision = 1 AND h.kind = 'created' \
                 WHERE t.creation_key = ?1",
                [key], |row| Ok((task_from_row(row)?, row.get(8)?, row.get(9)?)),
            ).optional().map_err(|e| TaskError::storage("无法核对创建请求", e))?;
            if let Some((task, original_title, original_description)) = existing {
                if original_title != title || original_description != description {
                    return Err(TaskError::new("TOKEN_CONFLICT", "该提交标识已用于其他内容，请先核对任务列表。"));
                }
                transaction.commit().map_err(|e| TaskError::storage("无法结束创建核对", e))?;
                return Ok(task);
            }
            let id: String = transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成任务身份", e))?;
            transaction.execute(
                "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES (?1, ?2, ?3, ?4, 0, 'todo', 1)",
                params![id, key, title, description],
            ).map_err(|e| TaskError::storage("无法创建任务", e))?;
            transaction.execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES (?1, 1, 'created', ?2, ?3)",
                params![id, title, description],
            ).map_err(|e| TaskError::storage("无法记录任务创建", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务创建", e))?;
            Ok(Task { id, title: title.into(), description: description.into(), progress: 0, pool: "todo".into(), revision: 1, archived_at: None, converted_at: None })
        })
    }

    /// Creates an independent copy of a task in `target_pool`.
    ///
    /// The source identity is only used to prove the source still exists and, when
    /// the interface sends no snapshot, to read the values to copy. The copy gets a
    /// new id, `revision = 1`, a fresh `created_at`, no source relation and only one
    /// `created` history row. `copy_key` is the unique `creation_key` of that paste,
    /// so sending the same key again returns the already created copy instead of
    /// creating a second one.
    pub fn copy(
        &self,
        source_id: &str,
        target_pool: &str,
        copy_key: &str,
        snapshot: Option<&CopySnapshot>,
    ) -> Result<Task, TaskError> {
        validate_pool(target_pool)?;
        validate_key(copy_key)?;
        if source_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        let frozen = match snapshot {
            Some(snapshot) => {
                validate_content(&snapshot.title, &snapshot.description)?;
                Some((
                    snapshot.title.as_str(),
                    snapshot.description.as_str(),
                    progress_from_number(snapshot.progress)?,
                ))
            }
            None => None,
        };
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始复制任务", e))?;
            let existing: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE creation_key = ?1",
                [copy_key], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法核对粘贴请求", e))?;
            if let Some(task) = existing {
                transaction.commit().map_err(|e| TaskError::storage("无法结束粘贴核对", e))?;
                return Ok(task);
            }
            let source: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [source_id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要复制的任务", e))?;
            let source = source.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&source)?;
            ensure_not_trashed(&transaction, &source.id)?;
            let (title, description, progress) = match frozen {
                Some((title, description, progress)) => (title, description, progress),
                None => (source.title.as_str(), source.description.as_str(), source.progress),
            };
            let id: String = transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成任务身份", e))?;
            transaction.execute(
                "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                params![id, copy_key, title, description, progress, target_pool],
            ).map_err(|e| TaskError::storage("无法复制任务", e))?;
            transaction.execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES (?1, 1, 'created', ?2, ?3)",
                params![id, title, description],
            ).map_err(|e| TaskError::storage("无法记录副本创建", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务复制", e))?;
            Ok(Task {
                id,
                title: title.to_string(),
                description: description.to_string(),
                progress,
                pool: target_pool.to_string(),
                revision: 1,
                archived_at: None,
                converted_at: None,
            })
        })
    }

    /// Edits the title and description of an active task without changing its pool,
    /// progress or identity. A stale `expected_revision` is still rejected, and an
    /// archived task must be restored before its content can be edited again.
    pub fn edit(
        &self,
        id: &str,
        expected_revision: i64,
        title: &str,
        description: &str,
    ) -> Result<Task, TaskError> {
        validate_content(title, description)?;
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始保存修改", e))?;
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要修改的任务", e))?;
            let current = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&current)?;
            ensure_not_trashed(&transaction, &current.id)?;
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已被更新，当前修改未保存。请重新查看最新内容。"));
            }
            if current.archived_at.is_some() {
                return Err(TaskError::new("VALIDATION", "归档任务需先恢复才能编辑内容。"));
            }
            if current.title == title && current.description == description {
                transaction.commit().map_err(|e| TaskError::storage("无法结束修改检查", e))?;
                return Ok(current);
            }
            let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
            let changed = transaction.execute(
                "UPDATE tasks SET title = ?1, description = ?2, revision = ?3, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?4 AND revision = ?5",
                params![title, description, revision, id, expected_revision],
            ).map_err(|e| TaskError::storage("无法保存任务修改", e))?;
            if changed != 1 { return Err(TaskError::new("CONFLICT", "任务已被更新，当前修改未保存。")); }
            transaction.execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES (?1, ?2, 'edited', ?3, ?4)",
                params![id, revision, title, description],
            ).map_err(|e| TaskError::storage("无法记录任务修改", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务修改", e))?;
            Ok(Task { title: title.into(), description: description.into(), revision, ..current })
        })
    }

    /// Moves an active task to another pool without touching its content or progress.
    /// A stale `expected_revision` is rejected instead of overwriting the newer record;
    /// moving to the pool the task already is in changes nothing. An archived task has
    /// to be restored first, so restoring is the only way back into a pool.
    pub fn move_to(
        &self,
        id: &str,
        target_pool: &str,
        expected_revision: i64,
    ) -> Result<Task, TaskError> {
        validate_pool(target_pool)?;
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始移动任务", e))?;
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要移动的任务", e))?;
            let current = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&current)?;
            ensure_not_trashed(&transaction, &current.id)?;
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已被更新，当前移动未执行。请刷新后重试。"));
            }
            if current.archived_at.is_some() {
                return Err(TaskError::new("VALIDATION", "归档任务不能直接移池，请先恢复。"));
            }
            if current.pool == target_pool {
                transaction.commit().map_err(|e| TaskError::storage("无法结束移动检查", e))?;
                return Ok(current);
            }
            let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
            let changed = transaction.execute(
                "UPDATE tasks SET pool = ?1, revision = ?2, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?3 AND revision = ?4",
                params![target_pool, revision, id, expected_revision],
            ).map_err(|e| TaskError::storage("无法保存任务移动", e))?;
            if changed != 1 { return Err(TaskError::new("CONFLICT", "任务已被更新，当前移动未执行。请刷新后重试。")); }
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务移动", e))?;
            Ok(Task { pool: target_pool.into(), revision, ..current })
        })
    }

    /// Sets the progress of a task without changing its pool or content. This also
    /// works for archived tasks: progress is the one field still writable while
    /// archived, and writing it never restores the task or refreshes `archived_at`.
    /// Only `progress`, `revision` and `updated_at` change; the task history is left
    /// untouched. A stale `expected_revision` is rejected instead of overwriting the
    /// newer record, and values outside 0..=100 are never written.
    pub fn set_progress(
        &self,
        id: &str,
        expected_revision: i64,
        progress: i64,
    ) -> Result<Task, TaskError> {
        validate_progress(progress)?;
        if id.is_empty() || expected_revision < 1 {
            return Err(TaskError::new("VALIDATION", "任务身份或版本无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始保存进度", e))?;
            let (task, _) = set_progress_in(&transaction, id, expected_revision, progress)?;
            transaction
                .commit()
                .map_err(|e| TaskError::storage("无法提交任务进度", e))?;
            Ok(task)
        })
    }

    /// EP25 midnight settlement, called once on startup and by `settle_now`.
    ///
    /// An untimed task (no schedule block) is a standing item the user put into
    /// today on purpose: it stays in the today pool across midnight with its
    /// progress, content, revision and history untouched. Only a task whose
    /// schedule blocks all ended before `today` moves back to the todo pool; a
    /// task with any block for today or later also stays. Timed arrangements can
    /// therefore expire, but plain tasks never have to be recreated and re-dragged
    /// every morning. Completed (100%) tasks stay in the today pool untouched,
    /// other pools and archived or converted records are never touched, and no
    /// `task_history` row is written. Moving a task still bumps `revision` and
    /// refreshes `updated_at`.
    ///
    /// The same date is processed at most once: a same-day repeat, or an earlier
    /// date after a clock rollback, returns `skipped` without writing anything. A
    /// gap of several days settles only the current date (`missed_days` reports how
    /// many dates were skipped) instead of replaying every missed day. The first
    /// run on a database without a watermark only records the baseline date: a
    /// fresh install must not push tasks the user just put into today back to todo.
    ///
    /// The candidate rows are read under `BEGIN IMMEDIATE`, so a task the user moved
    /// out of the today pool before the lock is left alone, and every update carries
    /// the revision it read, so a row changed in between is not overwritten. Any
    /// failure rolls the whole run back and leaves the watermark where it was.
    pub fn settle(&self, today: &str) -> Result<Settlement, TaskError> {
        validate_settlement_date(today)?;
        self.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始午夜结算", e))?;
            let previous: Option<String> = transaction
                .query_row(
                    "SELECT value FROM app_meta WHERE key = 'last_settled_date'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| TaskError::storage("无法读取上次结算日期", e))?;
            let Some(previous) = previous else {
                transaction
                    .execute(
                        "INSERT INTO app_meta (key, value) VALUES ('last_settled_date', ?1)",
                        [today],
                    )
                    .map_err(|e| TaskError::storage("无法记录首个结算日期", e))?;
                transaction
                    .commit()
                    .map_err(|e| TaskError::storage("无法提交首个结算日期", e))?;
                return Ok(Settlement {
                    date: today.into(),
                    previous_date: None,
                    outcome: "baseline".into(),
                    moved: 0,
                    kept: 0,
                    missed_days: 0,
                });
            };
            validate_settlement_date(&previous)
                .map_err(|_| TaskError::new("STORAGE", "已保存的结算日期无效，本次结算未执行。"))?;
            if today <= previous.as_str() {
                transaction
                    .commit()
                    .map_err(|e| TaskError::storage("无法结束午夜结算", e))?;
                return Ok(Settlement {
                    date: today.into(),
                    previous_date: Some(previous),
                    outcome: "skipped".into(),
                    moved: 0,
                    kept: 0,
                    missed_days: 0,
                });
            }
            let kept: i64 = transaction
                .query_row(
                    "SELECT count(*) FROM tasks WHERE pool = 'today' AND progress = 100 \
                 AND archived_at IS NULL AND converted_at IS NULL",
                    [],
                    |row| row.get(0),
                )
                .map_err(|e| TaskError::storage("无法统计今日池已完成任务", e))?;
            let missed_days: i64 = transaction
                .query_row(
                    "SELECT CAST(julianday(?1) - julianday(?2) AS INTEGER) - 1",
                    params![today, previous],
                    |row| row.get(0),
                )
                .map_err(|e| TaskError::storage("无法计算跨过的天数", e))?;
            // Only timed tasks whose every schedule block has already ended are
            // candidates. A task without any block, or with a block for today or
            // later, stays in the today pool: those are the standing items the
            // user should not have to recreate after midnight.
            let candidates: Vec<(String, i64)> = {
                let mut statement = transaction
                    .prepare(SETTLEMENT_CANDIDATES_SQL)
                    .map_err(|e| TaskError::storage("无法读取待结算任务", e))?;
                let rows = statement
                    .query_map(params![today], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(|e| TaskError::storage("无法读取待结算任务", e))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(|e| TaskError::storage("无法读取待结算任务", e))?
            };
            let mut moved = 0_i64;
            for (id, revision) in candidates {
                let next = revision
                    .checked_add(1)
                    .ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
                let changed = transaction
                    .execute(
                        "UPDATE tasks SET pool = 'todo', revision = ?1, \
                     updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                     WHERE id = ?2 AND revision = ?3 AND pool = 'today' AND progress < 100 \
                     AND archived_at IS NULL AND converted_at IS NULL",
                        params![next, id, revision],
                    )
                    .map_err(|e| TaskError::storage("无法保存午夜结算", e))?;
                if changed != 1 {
                    return Err(TaskError::new(
                        "STORAGE",
                        "结算期间任务已被更新，本次结算未执行。",
                    ));
                }
                moved += 1;
            }
            transaction
                .execute(
                    "INSERT INTO app_meta (key, value) VALUES ('last_settled_date', ?1) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [today],
                )
                .map_err(|e| TaskError::storage("无法记录结算日期", e))?;
            transaction
                .commit()
                .map_err(|e| TaskError::storage("无法提交午夜结算", e))?;
            Ok(Settlement {
                date: today.into(),
                previous_date: Some(previous),
                outcome: "settled".into(),
                moved,
                kept,
                missed_days,
            })
        })
    }

    /// Read-only preview shares exactly the formal settlement predicate. It
    /// never writes a watermark, revisions, pools, or task history.
    pub fn settlement_preview(&self, next_date: &str) -> Result<Vec<Task>, TaskError> {
        validate_settlement_date(next_date)?;
        self.with_connection(|connection| Self::settlement_preview_in(connection, next_date))
    }

    pub(crate) fn settlement_preview_in(
        connection: &Connection,
        next_date: &str,
    ) -> Result<Vec<Task>, TaskError> {
        validate_settlement_date(next_date)?;
        let previous: Option<String> = connection
            .query_row(
                "SELECT value FROM app_meta WHERE key='last_settled_date'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| TaskError::storage("无法读取回流预览的结算日期", error))?;
        // Match formal settlement's baseline and clock-rollback safeguards.
        let Some(previous) = previous else {
            return Ok(Vec::new());
        };
        validate_settlement_date(&previous)
            .map_err(|_| TaskError::new("STORAGE", "已保存的结算日期无效，无法预览回流任务。"))?;
        if next_date <= previous.as_str() {
            return Ok(Vec::new());
        }
        let ids = {
            let mut statement = connection
                .prepare(SETTLEMENT_CANDIDATES_SQL)
                .map_err(|error| TaskError::storage("无法预览回流任务", error))?;
            let rows = statement
                .query_map([next_date], |row| row.get::<_, String>(0))
                .map_err(|error| TaskError::storage("无法预览回流任务", error))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|error| TaskError::storage("无法预览回流任务", error))?
        };
        ids.into_iter().map(|id| connection.query_row(
            "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id=?1",
            [id], task_from_row,
        ).map_err(|error| TaskError::storage("无法读取回流任务", error))).collect()
    }

    /// Records one inspiration note. A note has no progress and belongs to no
    /// pool: only the text is stored. The title must not be blank, the body may
    /// be empty.
    pub fn create_note(&self, title: &str, body: &str) -> Result<Note, TaskError> {
        validate_note_content(title, body)?;
        self.with_connection(|connection| {
            let id: String = connection
                .query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成便签身份", e))?;
            connection
                .execute(
                    "INSERT INTO notes (id, title, body) VALUES (?1, ?2, ?3)",
                    params![id, title, body],
                )
                .map_err(|e| TaskError::storage("无法创建便签", e))?;
            connection
                .query_row(
                    "SELECT id, title, body, created_at, updated_at FROM notes WHERE id = ?1",
                    [&id],
                    note_from_row,
                )
                .map_err(|e| TaskError::storage("无法读取新建便签", e))
        })
    }

    /// Every note, newest first.
    pub fn list_notes(&self) -> Result<Vec<Note>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, title, body, created_at, updated_at FROM notes ORDER BY created_at DESC, rowid DESC"
            ).map_err(|e| TaskError::storage("无法读取便签", e))?;
            let rows = statement.query_map([], note_from_row).map_err(|e| TaskError::storage("无法读取便签", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|e| TaskError::storage("无法读取便签", e))
        })
    }

    /// Permanently removes one inspiration note.
    ///
    /// Only the `notes` row is affected: tasks (including read-only D7
    /// conversion records), task history, archives and trash are untouched.
    /// A missing row is reported as NOT_FOUND so the UI can refresh instead of
    /// silently claiming success.
    pub fn delete_note(&self, note_id: &str) -> Result<(), TaskError> {
        if note_id.trim().is_empty() {
            return Err(TaskError::new("VALIDATION", "便签身份无效。"));
        }
        self.with_connection(|connection| {
            let changed = connection
                .execute("DELETE FROM notes WHERE id = ?1", [note_id])
                .map_err(|e| TaskError::storage("无法删除便签", e))?;
            if changed == 0 {
                return Err(TaskError::new("NOT_FOUND", "便签已不存在，请刷新。"));
            }
            Ok(())
        })
    }

    /// D2: turns one note into a brand-new task.
    ///
    /// The task gets a new identity, `progress = 0`, `pool = 'todo'`,
    /// `revision = 1` and one `created` history row carrying the note text; the
    /// note row is deleted in the same transaction. `conversion_key` becomes the
    /// task's `creation_key`, so repeating the request returns the task that
    /// already exists instead of creating a second one.
    pub fn convert_note_to_task(
        &self,
        note_id: &str,
        conversion_key: &str,
    ) -> Result<Task, TaskError> {
        validate_key(conversion_key)?;
        if note_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "便签身份无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始便签转换", e))?;
            let existing: Option<(Task, String, String)> = transaction.query_row(
                "SELECT t.id, t.title, t.description, t.progress, t.pool, t.revision, t.archived_at, t.converted_at, h.title, h.description \
                 FROM tasks t JOIN task_history h ON h.task_id = t.id AND h.revision = 1 AND h.kind = 'created' \
                 WHERE t.creation_key = ?1",
                [conversion_key], |row| Ok((task_from_row(row)?, row.get(8)?, row.get(9)?)),
            ).optional().map_err(|e| TaskError::storage("无法核对转换请求", e))?;
            let note: Option<Note> = transaction.query_row(
                "SELECT id, title, body, created_at, updated_at FROM notes WHERE id = ?1",
                [note_id], note_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要转换的便签", e))?;
            if let Some((task, original_title, original_description)) = existing {
                // A replay after a successful conversion finds no note left and
                // simply returns the task. While the note still exists its text
                // must match, which separates a retry from a reused key.
                if let Some(note) = note.as_ref() {
                    if note.title != original_title || note.body != original_description {
                        return Err(TaskError::new("TOKEN_CONFLICT", "该转换标识已用于其他内容，请先核对任务列表。"));
                    }
                }
                transaction.commit().map_err(|e| TaskError::storage("无法结束转换核对", e))?;
                return Ok(task);
            }
            let note = note.ok_or_else(|| TaskError::new("NOT_FOUND", "便签已不存在，可能已被转换，请刷新。"))?;
            validate_content(&note.title, &note.body)?;
            let id: String = transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成任务身份", e))?;
            transaction.execute(
                "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES (?1, ?2, ?3, ?4, 0, 'todo', 1)",
                params![id, conversion_key, note.title, note.body],
            ).map_err(|e| TaskError::storage("无法创建转换任务", e))?;
            transaction.execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES (?1, 1, 'created', ?2, ?3)",
                params![id, note.title, note.body],
            ).map_err(|e| TaskError::storage("无法记录转换任务创建", e))?;
            let removed = transaction.execute("DELETE FROM notes WHERE id = ?1", [note_id])
                .map_err(|e| TaskError::storage("无法删除已转换便签", e))?;
            if removed != 1 {
                return Err(TaskError::new("STORAGE", "便签删除结果不一致，转换已回滚。"));
            }
            transaction.commit().map_err(|e| TaskError::storage("无法提交便签转换", e))?;
            Ok(Task {
                id,
                title: note.title,
                description: note.body,
                progress: 0,
                pool: "todo".into(),
                revision: 1,
                archived_at: None,
                converted_at: None,
            })
        })
    }

    /// D7: turns one active task into a read-only conversion record and records
    /// the inspiration as a note.
    ///
    /// The task keeps its identity, pool, progress and entire history; only
    /// `converted_at`, `revision` and `updated_at` change and no history row is
    /// added (converting is a state change, not a content edit). The note text
    /// is the task title and description, so D2 and D7 round-trip. The
    /// `conversion_key` is stored as the note's `creation_key`: a replay returns
    /// the same note, and a key used for a different task is rejected.
    pub fn convert_task_to_note(
        &self,
        task_id: &str,
        conversion_key: &str,
    ) -> Result<Note, TaskError> {
        validate_key(conversion_key)?;
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始任务转换", e))?;
            let existing: Option<Note> = transaction.query_row(
                "SELECT id, title, body, created_at, updated_at FROM notes WHERE creation_key = ?1",
                [conversion_key], note_from_row,
            ).optional().map_err(|e| TaskError::storage("无法核对转换请求", e))?;
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [task_id], task_from_row,
            ).optional().map_err(|e| TaskError::storage("无法读取要转换的任务", e))?;
            if let Some(note) = existing {
                if let Some(task) = current.as_ref() {
                    if note.title != task.title || note.body != task.description {
                        return Err(TaskError::new("TOKEN_CONFLICT", "该转换标识已用于其他内容，请先核对灵感列表。"));
                    }
                }
                transaction.commit().map_err(|e| TaskError::storage("无法结束转换核对", e))?;
                return Ok(note);
            }
            let task = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            ensure_active(&task)?;
            ensure_not_trashed(&transaction, &task.id)?;
            validate_note_content(&task.title, &task.description)?;
            let id: String = transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成便签身份", e))?;
            transaction.execute(
                "INSERT INTO notes (id, creation_key, title, body) VALUES (?1, ?2, ?3, ?4)",
                params![id, conversion_key, task.title, task.description],
            ).map_err(|e| TaskError::storage("无法创建转换便签", e))?;
            let changed = transaction.execute(
                "UPDATE tasks SET converted_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), \
                 revision = revision + 1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') \
                 WHERE id = ?1 AND converted_at IS NULL",
                [task_id],
            ).map_err(|e| TaskError::storage("无法标记只读转换记录", e))?;
            if changed != 1 {
                return Err(TaskError::new("CONFLICT", "任务状态已变化，本次转换未执行。请刷新后重试。"));
            }
            let note = transaction.query_row(
                "SELECT id, title, body, created_at, updated_at FROM notes WHERE id = ?1",
                [&id], note_from_row,
            ).map_err(|e| TaskError::storage("无法读取转换便签", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交任务转换", e))?;
            Ok(note)
        })
    }

    // ---- EP41: planned time blocks -------------------------------------------

    /// Every block of one task, earliest first. The start remains a local wall
    /// time; the returned end is projected using the current zone and elapsed time.
    pub fn list_blocks(&self, task_id: &str) -> Result<Vec<TaskBlock>, TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        let zone = local_time::current_zone_key().ok();
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone FROM task_blocks \
                 WHERE task_id = ?1 ORDER BY start_at ASC, rowid ASC",
            ).map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let rows = statement.query_map([task_id], block_from_row)
                .map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let blocks = rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let blocks = blocks.into_iter().map(|block| project_block_in(block, &Local, zone.as_deref())).collect();
            ensure_schedule_zone_stable(&zone)?;
            Ok(blocks)
        })
    }

    /// Every block that overlaps `[start_date, end_date]` in local wall-clock time,
    /// inclusive. A block that starts the day before and runs past midnight is
    /// returned too, because its second half belongs to the window's first day.
    pub fn list_blocks_range(
        &self,
        start_date: &str,
        end_date: &str,
    ) -> Result<Vec<TaskBlock>, TaskError> {
        if local_date_parts(start_date).is_none() || local_date_parts(end_date).is_none() {
            return Err(TaskError::new("VALIDATION", "日期格式应为 YYYY-MM-DD。"));
        }
        if end_date < start_date {
            return Err(TaskError::new("VALIDATION", "结束日期不能早于开始日期。"));
        }
        let to = format!("{end_date}T23:59");
        let zone = local_time::current_zone_key().ok();
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT b.id, b.task_id, b.start_at, b.end_at, b.revision, b.created_at, b.updated_at, \
                 b.elapsed_minutes, b.start_occurrence, b.end_occurrence, b.occurrence_zone \
                 FROM task_blocks b JOIN tasks t ON t.id = b.task_id \
                 WHERE b.start_at <= ?1 AND t.archived_at IS NULL AND t.converted_at IS NULL \
                   AND b.task_id NOT IN (SELECT task_id FROM task_trash) \
                 ORDER BY b.start_at ASC, b.rowid ASC",
            ).map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let rows = statement.query_map([&to], block_from_row)
                .map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let blocks = rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| TaskError::storage("无法读取时间块", e))?;
            let blocks = blocks.into_iter().map(|block| project_block_in(block, &Local, zone.as_deref()))
                .filter(|block| block_overlaps_dates(block, start_date, end_date)).collect();
            ensure_schedule_zone_stable(&zone)?;
            Ok(blocks)
        })
    }

    /// Only incomplete active todo tasks whose plans overlap this date qualify.
    /// Multiple blocks for a task are one prompt; an explicit decision is final
    /// for that task and date, including after a restart.
    pub fn planned_prompts(&self, date: &str) -> Result<Vec<PlannedPrompt>, TaskError> {
        validate_settlement_date(date)?;
        let last_minute = format!("{date}T23:59");
        self.with_connection(|connection| {
            let zone = local_time::current_zone_key().ok();
            let mut statement = connection.prepare(
                "SELECT t.id, t.title, t.revision, b.id, b.task_id, b.start_at, b.end_at, b.revision, \
                 b.created_at, b.updated_at, b.elapsed_minutes, b.start_occurrence, b.end_occurrence, b.occurrence_zone FROM tasks t \
                 JOIN task_blocks b ON b.task_id = t.id \
                 LEFT JOIN planned_prompt_responses r ON r.task_id = t.id AND r.prompt_date = ?1 \
                 WHERE t.pool = 'todo' AND t.progress < 100 AND t.archived_at IS NULL \
                   AND t.converted_at IS NULL AND b.start_at <= ?2 \
                   AND r.task_id IS NULL \
                 ORDER BY b.start_at, t.title, t.id",
            ).map_err(|error| TaskError::storage("无法读取今日计划提示", error))?;
            let rows = statement.query_map(params![date, last_minute], |row| {
                Ok((PlannedPrompt { task_id: row.get(0)?, title: row.get(1)?, revision: row.get(2)?, block_count: 0 }, block_from_row_at(row, 3)?))
            }).map_err(|error| TaskError::storage("无法读取今日计划提示", error))?;
            let mut prompts: Vec<PlannedPrompt> = Vec::new();
            for row in rows {
                let (prompt, block) = row.map_err(|error| TaskError::storage("无法读取今日计划提示", error))?;
                let block = project_block_in(block, &Local, zone.as_deref());
                if !block_overlaps_day(&block, date) { continue; }
                if let Some(existing) = prompts.iter_mut().find(|item| item.task_id == prompt.task_id) {
                    existing.block_count += 1;
                } else {
                    prompts.push(PlannedPrompt { block_count: 1, ..prompt });
                }
            }
            ensure_schedule_zone_stable(&zone)?;
            Ok(prompts)
        })
    }

    /// Apply a user choice atomically with its same-day deduplication record.
    /// Eligibility and revision are rechecked under the write lock, so a stale
    /// prompt cannot move a task that was completed, archived or rescheduled.
    pub fn resolve_planned_prompt(
        &self,
        task_id: &str,
        date: &str,
        expected_revision: i64,
        outcome: &str,
    ) -> Result<Task, TaskError> {
        validate_settlement_date(date)?;
        if task_id.is_empty() || expected_revision < 1 || !matches!(outcome, "move" | "skip") {
            return Err(TaskError::new(
                "VALIDATION",
                "计划提示的任务、版本或选择无效。",
            ));
        }
        let last_minute = format!("{date}T23:59");
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法开始处理计划提示", error))?;
            // The write lock may have waited across midnight after the command's
            // first date check. Recheck under the lock before changing anything.
            let current_date: String = transaction.query_row("SELECT date('now', 'localtime')", [], |row| row.get(0))
                .map_err(|error| TaskError::storage("无法核对当前日期", error))?;
            if current_date != date {
                return Err(TaskError::new("DATE_CHANGED", "日期已经变化，请重新查看今日安排。"));
            }
            let current: Option<Task> = transaction.query_row(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at FROM tasks WHERE id = ?1",
                [task_id], task_from_row,
            ).optional().map_err(|error| TaskError::storage("无法读取计划任务", error))?;
            let current = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            let previous: Option<String> = transaction.query_row(
                "SELECT outcome FROM planned_prompt_responses WHERE task_id = ?1 AND prompt_date = ?2",
                params![task_id, date], |row| row.get(0),
            ).optional().map_err(|error| TaskError::storage("无法核对计划提示记录", error))?;
            if let Some(previous) = previous {
                if previous != outcome { return Err(TaskError::new("CONFLICT", "这项计划今天已经处理，请刷新后查看。")); }
                transaction.commit().map_err(|error| TaskError::storage("无法结束计划提示核对", error))?;
                return Ok(current);
            }
            if current.revision != expected_revision {
                return Err(TaskError::new("CONFLICT", "任务已更新，本次选择未执行。请重新查看。"));
            }
            if current.pool != "todo" || current.progress >= 100 || current.archived_at.is_some() || current.converted_at.is_some() {
                return Err(TaskError::new("NO_LONGER_ELIGIBLE", "任务状态已变化，不再需要这条提示。"));
            }
            let zone = local_time::current_zone_key().ok();
            let blocks = {
                let mut statement = transaction.prepare(
                    "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone \
                     FROM task_blocks WHERE task_id = ?1 AND start_at <= ?2",
                ).map_err(|error| TaskError::storage("无法核对今日安排", error))?;
                let rows = statement.query_map(params![task_id, last_minute], block_from_row)
                    .map_err(|error| TaskError::storage("无法核对今日安排", error))?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(|error| TaskError::storage("无法核对今日安排", error))?
            };
            let has_plan = blocks.into_iter().map(|block| project_block_in(block, &Local, zone.as_deref()))
                .any(|block| block_overlaps_day(&block, date));
            ensure_schedule_zone_stable(&zone)?;
            if !has_plan { return Err(TaskError::new("NO_LONGER_ELIGIBLE", "今天的安排已更改，不再需要这条提示。")); }

            let result = if outcome == "move" {
                let revision = current.revision.checked_add(1).ok_or_else(|| TaskError::new("STORAGE", "任务版本已达到上限。"))?;
                let changed = transaction.execute(
                    "UPDATE tasks SET pool = 'today', revision = ?1, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE id = ?2 AND revision = ?3",
                    params![revision, task_id, expected_revision],
                ).map_err(|error| TaskError::storage("无法移入今日", error))?;
                if changed != 1 { return Err(TaskError::new("CONFLICT", "任务已更新，本次移动未执行。")); }
                Task { pool: "today".into(), revision, ..current }
            } else {
                current
            };
            transaction.execute(
                "INSERT INTO planned_prompt_responses (task_id, prompt_date, outcome) VALUES (?1, ?2, ?3)",
                params![task_id, date, outcome],
            ).map_err(|error| TaskError::storage("无法保存计划提示选择", error))?;
            ensure_schedule_zone_stable(&zone)?;
            transaction.commit().map_err(|error| TaskError::storage("无法提交计划提示选择", error))?;
            Ok(result)
        })
    }

    /// `creation_key` makes a repeated request harmless: the same key returns the
    /// block it already created instead of planning the same time twice. A key
    /// reused with different values is a conflict, like the task commands do.
    pub fn create_block(
        &self,
        task_id: &str,
        start_at: &str,
        end_at: &str,
        creation_key: &str,
    ) -> Result<TaskBlock, TaskError> {
        self.create_block_with_time(task_id, start_at, end_at, creation_key, None, None, None)
    }

    pub fn create_block_with_time(
        &self,
        task_id: &str,
        start_at: &str,
        end_at: &str,
        creation_key: &str,
        start_occurrence: Option<&str>,
        end_occurrence: Option<&str>,
        expected_zone: Option<&str>,
    ) -> Result<TaskBlock, TaskError> {
        validate_key(creation_key)?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始创建时间块", e))?;
            let exists: Option<String> = transaction
                .query_row("SELECT id FROM tasks WHERE id = ?1 AND id NOT IN (SELECT task_id FROM task_trash)", [task_id], |row| row.get(0))
                .optional()
                .map_err(|e| TaskError::storage("无法核对任务", e))?;
            exists.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            let existing: Option<TaskBlock> = transaction
                .query_row(
                    "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone FROM task_blocks WHERE creation_key = ?1",
                    [creation_key], block_from_row,
                )
                .optional()
                .map_err(|e| TaskError::storage("无法核对时间块请求", e))?;
            if let Some(block) = existing {
                if block.task_id != task_id || block.start_at != start_at || block.end_at != end_at
                    || block.start_occurrence.as_deref() != start_occurrence || block.end_occurrence.as_deref() != end_occurrence {
                    return Err(TaskError::new("TOKEN_CONFLICT", "该提交标识已用于其他时间块，请先核对安排。"));
                }
                let zone = local_time::current_zone_key().ok();
                let block = project_block_in(block, &Local, zone.as_deref());
                ensure_schedule_zone_stable(&zone)?;
                transaction.commit().map_err(|e| TaskError::storage("无法结束时间块核对", e))?;
                return Ok(block);
            }
            let zone = local_time::current_zone_key()?;
            if expected_zone.is_some_and(|expected| expected != zone) {
                return Err(TaskError::new("TIME_ZONE_CHANGED", "系统时区已变化，请重新确认安排。"));
            }
            let elapsed = local_time::elapsed_in(&Local, start_at, end_at, start_occurrence, end_occurrence)?;
            let id: String = transaction
                .query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                .map_err(|e| TaskError::storage("无法生成时间块身份", e))?;
            transaction.execute(
                "INSERT INTO task_blocks (id, task_id, start_at, end_at, revision, creation_key, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone) \
                 VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9)",
                params![id, task_id, start_at, end_at, creation_key, elapsed, start_occurrence, end_occurrence, zone],
            ).map_err(|e| TaskError::storage("无法创建时间块", e))?;
            let block = transaction.query_row(
                "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone FROM task_blocks WHERE id = ?1",
                [&id], block_from_row,
            ).map_err(|e| TaskError::storage("无法读取新建时间块", e))?;
            if local_time::current_zone_key()?.as_str() != zone {
                return Err(TaskError::new("TIME_ZONE_CHANGED", "系统时区已变化，请重新确认安排。"));
            }
            let block = project_block_in(block, &Local, Some(&zone));
            transaction.commit().map_err(|e| TaskError::storage("无法提交时间块", e))?;
            Ok(block)
        })
    }

    /// Overlap with other blocks is allowed on purpose: the current plan does not
    /// silently move anything, it only reports what the user planned.
    pub fn update_block(
        &self,
        id: &str,
        start_at: &str,
        end_at: &str,
        expected_revision: i64,
    ) -> Result<TaskBlock, TaskError> {
        self.update_block_with_time(
            id,
            start_at,
            end_at,
            expected_revision,
            None,
            None,
            None,
            false,
        )
    }

    pub fn update_block_with_time(
        &self,
        id: &str,
        start_at: &str,
        end_at: &str,
        expected_revision: i64,
        start_occurrence: Option<&str>,
        end_occurrence: Option<&str>,
        expected_zone: Option<&str>,
        preserve_duration: bool,
    ) -> Result<TaskBlock, TaskError> {
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始更新时间块", e))?;
            let current: Option<i64> = transaction.query_row("SELECT revision FROM task_blocks WHERE id = ?1", [id], |row| row.get(0))
                .optional().map_err(|e| TaskError::storage("无法核对时间块", e))?;
            match current {
                None => return Err(TaskError::new("NOT_FOUND", "时间块已不存在，请刷新后重试。")),
                Some(revision) if revision != expected_revision => return Err(TaskError::new("CONFLICT", "时间块已被修改，本次修改未保存。请刷新后重试。")),
                _ => {}
            }
            let zone = local_time::current_zone_key()?;
            if expected_zone.is_some_and(|expected| expected != zone) {
                return Err(TaskError::new("TIME_ZONE_CHANGED", "系统时区已变化，请重新确认安排。"));
            }
            let elapsed = local_time::elapsed_in(&Local, start_at, end_at, start_occurrence, end_occurrence)?;
            if preserve_duration {
                let old_elapsed: Option<i64> = transaction.query_row("SELECT elapsed_minutes FROM task_blocks WHERE id = ?1", [id], |row| row.get(0))
                    .map_err(|e| TaskError::storage("无法核对原安排时长", e))?;
                if old_elapsed != Some(elapsed) {
                    return Err(TaskError::new("TIME_DURATION_CHANGED", "此移动会改变实际时长，请通过编辑调整安排。"));
                }
            }
            let changed = transaction.execute(
                "UPDATE task_blocks SET start_at = ?2, end_at = ?3, elapsed_minutes = ?5, start_occurrence = ?6, \
                 end_occurrence = ?7, occurrence_zone = ?8, revision = revision + 1, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') WHERE id = ?1 AND revision = ?4 AND task_id NOT IN (SELECT task_id FROM task_trash)",
                params![id, start_at, end_at, expected_revision, elapsed, start_occurrence, end_occurrence, zone],
            ).map_err(|e| TaskError::storage("无法更新时间块", e))?;
            if changed == 0 {
                return Err(TaskError::new("CONFLICT", "时间块已被修改，本次修改未保存。请刷新后重试。"));
            }
            let block = transaction.query_row(
                "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone FROM task_blocks WHERE id = ?1",
                [id], block_from_row,
            ).map_err(|e| TaskError::storage("无法读取更新时间块", e))?;
            if local_time::current_zone_key()?.as_str() != zone {
                return Err(TaskError::new("TIME_ZONE_CHANGED", "系统时区已变化，请重新确认安排。"));
            }
            let block = project_block_in(block, &Local, Some(&zone));
            transaction.commit().map_err(|e| TaskError::storage("无法提交时间块", e))?;
            Ok(block)
        })
    }

    pub fn delete_block(&self, id: &str, expected_revision: i64) -> Result<(), TaskError> {
        self.with_connection(|connection| {
            let changed = connection.execute(
                "DELETE FROM task_blocks WHERE id = ?1 AND revision = ?2 AND task_id NOT IN (SELECT task_id FROM task_trash)",
                params![id, expected_revision],
            ).map_err(|e| TaskError::storage("无法删除时间块", e))?;
            if changed == 0 {
                let current: Option<i64> = connection
                    .query_row("SELECT revision FROM task_blocks WHERE id = ?1", [id], |row| row.get(0))
                    .optional()
                    .map_err(|e| TaskError::storage("无法核对时间块", e))?;
                return match current {
                    None => Err(TaskError::new("NOT_FOUND", "时间块已不存在，请刷新后重试。")),
                    Some(_) => Err(TaskError::new("CONFLICT", "时间块已被修改，本次删除未执行。请刷新后重试。")),
                };
            }
            Ok(())
        })
    }

    /// Removes the selected Beijing civil day from every planned block of one
    /// active task. Blocks are stored as local wall time plus elapsed duration,
    /// so clipping is performed on instants after resolving the current zone.
    /// The whole edit is atomic; retained history stays in task_blocks.
    pub fn remove_blocks_from_beijing_day(
        &self,
        task_id: &str,
        date: &str,
        expected_zone: &str,
    ) -> Result<usize, TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        validate_settlement_date(date)?;
        let (day_start, day_end) = beijing_day_bounds_seconds(date)?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法开始按日移除安排", error))?;
            let task_state: Option<(Option<String>, Option<String>, bool)> = transaction.query_row(
                "SELECT archived_at, converted_at, EXISTS(SELECT 1 FROM task_trash WHERE task_id = tasks.id) FROM tasks WHERE id = ?1",
                [task_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(|error| TaskError::storage("无法核对安排所属任务", error))?;
            let Some((archived_at, converted_at, trashed)) = task_state else {
                return Err(TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"));
            };
            if archived_at.is_some() || converted_at.is_some() || trashed {
                return Err(TaskError::new("VALIDATION", "归档、转换或回收任务不能修改排期。"));
            }

            let zone = local_time::current_zone_key()?;
            if zone != expected_zone {
                return Err(TaskError::new("TIME_ZONE_CHANGED", "系统时区已变化，请重新确认这次按日移除。"));
            }
            let rows = {
                let mut statement = transaction.prepare(
                    "SELECT id, task_id, start_at, end_at, revision, created_at, updated_at, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone \
                     FROM task_blocks WHERE task_id = ?1 ORDER BY start_at, rowid",
                ).map_err(|error| TaskError::storage("无法读取任务排期", error))?;
                let rows = statement.query_map([task_id], block_from_row)
                    .map_err(|error| TaskError::storage("无法读取任务排期", error))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(|error| TaskError::storage("无法读取任务排期", error))?
            };
            let mut changed_blocks = 0usize;
            for stored in rows {
                let block = project_block_in(stored, &Local, Some(&zone));
                if block.time_issue.is_some() {
                    return Err(TaskError::new("TIME_UNAVAILABLE", "任务含有无法可靠解释的旧排期，请先编辑该排期后再移除日期。"));
                }
                let elapsed = block.elapsed_minutes
                    .ok_or_else(|| TaskError::new("TIME_UNAVAILABLE", "排期缺少可靠时长，请先编辑后再移除日期。"))?;
                let start = local_time::resolve_in(&Local, &block.start_at, block.start_occurrence.as_deref())?.timestamp;
                let end = start.checked_add(elapsed * 60)
                    .ok_or_else(|| TaskError::new("VALIDATION", "排期时长超出支持范围。"))?;
                if start >= day_end || end <= day_start { continue; }

                let mut retained = Vec::with_capacity(2);
                if start < day_start { retained.push((start, end.min(day_start))); }
                if end > day_end { retained.push((start.max(day_end), end)); }
                if retained.is_empty() {
                    let deleted = transaction.execute(
                        "DELETE FROM task_blocks WHERE id = ?1 AND revision = ?2",
                        params![block.id, block.revision],
                    ).map_err(|error| TaskError::storage("无法移除当日排期", error))?;
                    if deleted != 1 { return Err(TaskError::new("CONFLICT", "排期已变化，请刷新后重试。")); }
                    changed_blocks += 1;
                    continue;
                }

                let (first_start, first_end) = retained[0];
                let (start_at, start_occurrence) = local_wall_at_timestamp(first_start)?;
                let (end_at, end_occurrence) = local_wall_at_timestamp(first_end)?;
                let first_elapsed = (first_end - first_start) / 60;
                if first_elapsed <= 0 || first_elapsed * 60 != first_end - first_start {
                    return Err(TaskError::new("TIME_UNAVAILABLE", "裁切后的排期边界不在整分钟，请先编辑该排期。"));
                }
                let updated = transaction.execute(
                    "UPDATE task_blocks SET start_at = ?2, end_at = ?3, elapsed_minutes = ?4, \
                     start_occurrence = ?5, end_occurrence = ?6, occurrence_zone = ?7, \
                     revision = revision + 1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now') \
                     WHERE id = ?1 AND revision = ?8",
                    params![block.id, start_at, end_at, first_elapsed, start_occurrence, end_occurrence, zone, block.revision],
                ).map_err(|error| TaskError::storage("无法保存裁切后的排期", error))?;
                if updated != 1 { return Err(TaskError::new("CONFLICT", "排期已变化，请刷新后重试。")); }

                if retained.len() == 2 {
                    let (second_start, second_end) = retained[1];
                    let (start_at, start_occurrence) = local_wall_at_timestamp(second_start)?;
                    let (end_at, end_occurrence) = local_wall_at_timestamp(second_end)?;
                    let second_elapsed = (second_end - second_start) / 60;
                    if second_elapsed <= 0 || second_elapsed * 60 != second_end - second_start {
                        return Err(TaskError::new("TIME_UNAVAILABLE", "裁切后的排期边界不在整分钟，请先编辑该排期。"));
                    }
                    let id: String = transaction.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))
                        .map_err(|error| TaskError::storage("无法生成拆分排期身份", error))?;
                    transaction.execute(
                        "INSERT INTO task_blocks (id, task_id, start_at, end_at, revision, elapsed_minutes, start_occurrence, end_occurrence, occurrence_zone) \
                         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8)",
                        params![id, task_id, start_at, end_at, second_elapsed, start_occurrence, end_occurrence, zone],
                    ).map_err(|error| TaskError::storage("无法保存拆分后的排期", error))?;
                }
                changed_blocks += 1;
            }
            ensure_schedule_zone_stable(&Some(zone.clone()))?;
            transaction.commit().map_err(|error| TaskError::storage("无法提交按日移除排期", error))?;
            Ok(changed_blocks)
        })
    }

    // ---- EP48: deadline dates ------------------------------------------------

    /// Every task that carries a deadline, earliest date first. The table holds at
    /// most one row per task, so the caller can join this by `task_id`.
    pub fn list_deadlines(&self) -> Result<Vec<Deadline>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT task_id, deadline_date, revision, created_at, updated_at FROM task_deadlines \
                 ORDER BY deadline_date ASC, task_id ASC",
            ).map_err(|e| TaskError::storage("无法读取截止日期", e))?;
            let rows = statement.query_map([], deadline_from_row)
                .map_err(|e| TaskError::storage("无法读取截止日期", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| TaskError::storage("无法读取截止日期", e))
        })
    }

    /// Sets (or replaces) the task's deadline date and returns the stored row.
    /// The first set inserts `revision = 1`; every later set increments it. The
    /// date is a strict local `YYYY-MM-DD`; `2026-02-30` is rejected instead of
    /// being normalised. A missing task is `NOT_FOUND` rather than a foreign-key
    /// storage error.
    pub fn set_deadline(&self, task_id: &str, date: &str) -> Result<Deadline, TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        validate_settlement_date(date)?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始设置截止日期", e))?;
            let exists: Option<String> = transaction
                .query_row("SELECT id FROM tasks WHERE id = ?1 AND id NOT IN (SELECT task_id FROM task_trash)", [task_id], |row| row.get(0))
                .optional()
                .map_err(|e| TaskError::storage("无法核对任务", e))?;
            exists.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            let changed = transaction.execute(
                "UPDATE task_deadlines SET deadline_date = ?2, revision = revision + 1, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE task_id = ?1",
                params![task_id, date],
            ).map_err(|e| TaskError::storage("无法更新截止日期", e))?;
            if changed == 0 {
                transaction.execute(
                    "INSERT INTO task_deadlines (task_id, deadline_date, revision) VALUES (?1, ?2, 1)",
                    params![task_id, date],
                ).map_err(|e| TaskError::storage("无法保存截止日期", e))?;
            }
            let deadline = transaction.query_row(
                "SELECT task_id, deadline_date, revision, created_at, updated_at FROM task_deadlines WHERE task_id = ?1",
                [task_id], deadline_from_row,
            ).map_err(|e| TaskError::storage("无法读取截止日期", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交截止日期", e))?;
            Ok(deadline)
        })
    }

    /// Removes the task's deadline. Clearing a task that has none is `NOT_FOUND`
    /// rather than a silent success, so the interface can report a stale view.
    pub fn clear_deadline(&self, task_id: &str) -> Result<(), TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        self.with_connection(|connection| {
            let changed = connection.execute(
                "DELETE FROM task_deadlines WHERE task_id = ?1 AND task_id NOT IN (SELECT task_id FROM task_trash)", [task_id],
            ).map_err(|e| TaskError::storage("无法清除截止日期", e))?;
            if changed == 0 {
                return Err(TaskError::new("NOT_FOUND", "任务没有截止日期，无需清除。"));
            }
            Ok(())
        })
    }

    // ---- EP56: F11 reminder data layer ---------------------------------------

    /// Stores the task's A/B/C choice and returns the saved row. The first set
    /// inserts `revision = 1`; every later set increments it, including saving
    /// the same mode again, so the interface can tell "saved" from "stale". A
    /// missing task is `NOT_FOUND`; a mode outside A/B/C is `VALIDATION` and
    /// writes nothing.
    pub fn set_reminder_mode(&self, task_id: &str, mode: &str) -> Result<ReminderState, TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        let mode = ReminderMode::parse(mode)
            .ok_or_else(|| TaskError::new("VALIDATION", "提醒模式无效：只支持 A、B 或 C。"))?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始设置提醒模式", e))?;
            let exists: Option<String> = transaction
                .query_row("SELECT id FROM tasks WHERE id = ?1 AND id NOT IN (SELECT task_id FROM task_trash)", [task_id], |row| row.get(0))
                .optional()
                .map_err(|e| TaskError::storage("无法核对任务", e))?;
            exists.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            let changed = transaction.execute(
                "UPDATE task_reminders SET mode = ?2, revision = revision + 1, \
                 updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now') WHERE task_id = ?1",
                params![task_id, mode.as_str()],
            ).map_err(|e| TaskError::storage("无法更新提醒模式", e))?;
            if changed == 0 {
                transaction.execute(
                    "INSERT INTO task_reminders (task_id, mode, revision) VALUES (?1, ?2, 1)",
                    params![task_id, mode.as_str()],
                ).map_err(|e| TaskError::storage("无法保存提醒模式", e))?;
            }
            let state = transaction.query_row(
                "SELECT task_id, mode, revision, updated_at FROM task_reminders WHERE task_id = ?1",
                [task_id], reminder_state_from_row,
            ).map_err(|e| TaskError::storage("无法读取提醒模式", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交提醒模式", e))?;
            Ok(state)
        })
    }

    /// Every stored reminder choice. A task without a row is not listed here; its
    /// effective mode is the default `C` (see `due_reminders`).
    pub fn list_reminder_modes(&self) -> Result<Vec<ReminderState>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection.prepare(
                "SELECT task_id, mode, revision, updated_at FROM task_reminders ORDER BY task_id ASC",
            ).map_err(|e| TaskError::storage("无法读取提醒模式", e))?;
            let rows = statement.query_map([], reminder_state_from_row)
                .map_err(|e| TaskError::storage("无法读取提醒模式", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| TaskError::storage("无法读取提醒模式", e))
        })
    }

    /// Every reminder event, oldest firing date first. Read-only: this is the
    /// history the tests and the evidence use to prove what actually fired.
    pub fn list_reminder_events(&self) -> Result<Vec<ReminderEvent>, TaskError> {
        self.with_connection(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT id, task_id, mode, due_date, fired_on, outcome, attempts, created_at \
                 FROM reminder_events ORDER BY fired_on ASC, id ASC",
                )
                .map_err(|e| TaskError::storage("无法读取提醒记录", e))?;
            let rows = statement
                .query_map([], reminder_event_from_row)
                .map_err(|e| TaskError::storage("无法读取提醒记录", e))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|e| TaskError::storage("无法读取提醒记录", e))
        })
    }

    /// A and B reminders that are due on `today` and have not fired yet, earliest
    /// deadline first and then by title. The decision order is the design's: a
    /// task without a deadline never reaches this table; C never fires; a
    /// completed, archived or D7-converted task is filtered on the `tasks` row
    /// itself; a deadline more than three days away, on the deadline day, or
    /// already past is not due. A fires at most once per natural date (also when
    /// the deadline was moved to another date the same day), B once per deadline
    /// date. The dates are calendar days, so no duration is involved.
    pub fn due_reminders(&self, today: &str) -> Result<Vec<DueReminder>, TaskError> {
        validate_settlement_date(today)?;
        let (year, month, day) = local_date_parts(today).ok_or_else(|| {
            TaskError::new("VALIDATION", "日期必须是 YYYY-MM-DD 格式的有效本地日期。")
        })?;
        let today_index = days_from_civil(year, month, day);
        self.with_connection(|connection| {
            let mut fired_a = connection.prepare(
                "SELECT 1 FROM reminder_events WHERE task_id = ?1 AND mode = 'A' AND fired_on = ?2",
            ).map_err(|e| TaskError::storage("无法核对已发提醒", e))?;
            let mut fired_b = connection.prepare(
                "SELECT 1 FROM reminder_events WHERE task_id = ?1 AND mode = 'B' AND due_date = ?2",
            ).map_err(|e| TaskError::storage("无法核对已发提醒", e))?;
            let mut statement = connection
                .prepare(
                    "SELECT d.task_id, t.title, d.deadline_date, r.mode \
                 FROM task_deadlines d JOIN tasks t ON t.id = d.task_id \
                 LEFT JOIN task_reminders r ON r.task_id = d.task_id \
                 WHERE t.progress < 100 AND t.archived_at IS NULL AND t.converted_at IS NULL \
                 ORDER BY d.deadline_date ASC, t.title ASC",
                )
                .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
            let mut rows = statement
                .query([])
                .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
            let mut due = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| TaskError::storage("无法读取待发提醒", e))?
            {
                let task_id: String = row
                    .get(0)
                    .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
                let title: String = row
                    .get(1)
                    .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
                let due_date: String = row
                    .get(2)
                    .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
                let mode_text: Option<String> = row
                    .get(3)
                    .map_err(|e| TaskError::storage("无法读取待发提醒", e))?;
                let mode = match mode_text {
                    Some(text) => ReminderMode::parse(&text).ok_or_else(|| {
                        TaskError::storage("无法读取待发提醒", format!("未知提醒模式：{text}"))
                    })?,
                    None => ReminderMode::DEFAULT,
                };
                if !mode.is_active() {
                    continue;
                }
                let (due_year, due_month, due_day) =
                    local_date_parts(&due_date).ok_or_else(|| {
                        TaskError::storage(
                            "无法读取待发提醒",
                            format!("截止日期格式无效：{due_date}"),
                        )
                    })?;
                let days_left = days_from_civil(due_year, due_month, due_day) - today_index;
                if !(1..=REMINDER_LEAD_DAYS).contains(&days_left) {
                    continue;
                }
                let fired = match mode {
                    ReminderMode::A => fired_a
                        .query_row(params![task_id, today], |_| Ok(()))
                        .optional()
                        .map_err(|e| TaskError::storage("无法核对已发提醒", e))?
                        .is_some(),
                    ReminderMode::B => fired_b
                        .query_row(params![task_id, due_date], |_| Ok(()))
                        .optional()
                        .map_err(|e| TaskError::storage("无法核对已发提醒", e))?
                        .is_some(),
                    ReminderMode::C => false,
                };
                if fired {
                    continue;
                }
                due.push(DueReminder {
                    task_id,
                    title,
                    mode,
                    days_left,
                    due_date,
                });
            }
            Ok(due)
        })
    }

    /// Records that a reminder fired. The mode comes from the task's stored
    /// choice, so a task switched to C cannot record an active reminder. The row
    /// is idempotent on its natural key: A by (task, firing date) — one reminder
    /// per natural date even if the deadline moved that day — and B by (task, due
    /// date), so a B reminder cannot fire twice for one deadline even when the
    /// caller passes another firing date. A repeat returns the row that already
    /// exists instead of writing a second one. The caller supplies the mode it
    /// presented; mode, deadline and task eligibility are checked under the same
    /// write lock so a stale presentation cannot consume a different reminder.
    pub fn record_reminder(
        &self,
        task_id: &str,
        due_date: &str,
        fired_on: &str,
        outcome: &str,
        expected_mode: &str,
    ) -> Result<ReminderEvent, TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        validate_settlement_date(due_date)?;
        validate_settlement_date(fired_on)?;
        if !REMINDER_OUTCOMES.iter().any(|known| *known == outcome) {
            return Err(TaskError::new("VALIDATION", "提醒结果无效：只支持 pending、delivered、failed、unknown、missed 或 shown-startup。"));
        }
        let expected_mode = ReminderMode::parse(expected_mode)
            .filter(|mode| mode.is_active())
            .ok_or_else(|| TaskError::new("VALIDATION", "主动提醒只支持 A 或 B 模式。"))?;
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| TaskError::storage("无法开始记录提醒", e))?;
            let current: Option<(String, Option<String>)> = transaction
                .query_row(
                    "SELECT COALESCE(r.mode, 'C'), d.deadline_date FROM tasks t \
                     LEFT JOIN task_reminders r ON r.task_id = t.id \
                     LEFT JOIN task_deadlines d ON d.task_id = t.id WHERE t.id = ?1",
                    [task_id], |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|e| TaskError::storage("无法核对任务", e))?;
            let (mode_text, current_deadline) = current.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在，请刷新列表。"))?;
            let mode = ReminderMode::parse(&mode_text)
                .ok_or_else(|| TaskError::storage("无法记录提醒", format!("未知提醒模式：{mode_text}")))?;
            if mode != expected_mode {
                return Err(TaskError::new("NO_LONGER_ELIGIBLE", "提醒方式已变化，请重新查看。"));
            }
            let existing: Option<ReminderEvent> = match mode {
                ReminderMode::A => transaction.query_row(
                    "SELECT id, task_id, mode, due_date, fired_on, outcome, attempts, created_at \
                     FROM reminder_events WHERE task_id = ?1 AND mode = 'A' AND fired_on = ?2 ORDER BY id ASC LIMIT 1",
                    params![task_id, fired_on], reminder_event_from_row,
                ).optional(),
                ReminderMode::B => transaction.query_row(
                    "SELECT id, task_id, mode, due_date, fired_on, outcome, attempts, created_at \
                     FROM reminder_events WHERE task_id = ?1 AND mode = 'B' AND due_date = ?2 ORDER BY id ASC LIMIT 1",
                    params![task_id, due_date], reminder_event_from_row,
                ).optional(),
                ReminderMode::C => Ok(None),
            }.map_err(|e| TaskError::storage("无法核对提醒记录", e))?;
            if let Some(event) = existing {
                transaction.commit().map_err(|e| TaskError::storage("无法结束提醒核对", e))?;
                return Ok(event);
            }
            if current_deadline.as_deref() != Some(due_date) {
                return Err(TaskError::new("NO_LONGER_ELIGIBLE", "截止日期已变化，请重新查看提醒。"));
            }
            let active: bool = transaction.query_row(
                "SELECT progress < 100 AND archived_at IS NULL AND converted_at IS NULL FROM tasks WHERE id = ?1",
                [task_id], |row| row.get(0),
            ).map_err(|e| TaskError::storage("无法核对提醒资格", e))?;
            if !active {
                return Err(TaskError::new("NO_LONGER_ELIGIBLE", "任务已完成或归档，不再需要提醒。"));
            }
            transaction.execute(
                "INSERT INTO reminder_events (task_id, mode, due_date, fired_on, outcome) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![task_id, mode.as_str(), due_date, fired_on, outcome],
            ).map_err(|e| TaskError::storage("无法记录提醒", e))?;
            let id = transaction.last_insert_rowid();
            let event = transaction.query_row(
                "SELECT id, task_id, mode, due_date, fired_on, outcome, attempts, created_at \
                 FROM reminder_events WHERE id = ?1",
                [id], reminder_event_from_row,
            ).map_err(|e| TaskError::storage("无法读取提醒记录", e))?;
            transaction.commit().map_err(|e| TaskError::storage("无法提交提醒记录", e))?;
            Ok(event)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        sync::{Arc, Barrier},
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn trash_preserves_data_revokes_grants_and_restores_to_todo() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let task = store.create("trash-task", "保留内容", "描述").unwrap();
        let task = store.set_progress(&task.id, task.revision, 40).unwrap();
        let task = store.move_to(&task.id, "today", task.revision).unwrap();
        let block = store
            .create_block(
                &task.id,
                "2026-11-03T09:00",
                "2026-11-03T10:00",
                "trash-block",
            )
            .unwrap();
        store.set_deadline(&task.id, "2026-11-05").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        let before_history = history_of(&directory.join(DATABASE_FILE_NAME), &task.id);
        let deleted = store.trash(&task.id, task.revision).unwrap();
        assert!(store.list().unwrap().is_empty());
        assert!(store.list_archived().unwrap().is_empty());
        assert_eq!(store.list_trash().unwrap(), vec![deleted.clone()]);
        assert_eq!(store.trash(&task.id, task.revision).unwrap(), deleted);
        assert!(store.codex_grants().unwrap().is_empty());
        assert!(store.codex_set_grant(&task.id, true).is_err());
        assert!(store.set_progress(&task.id, deleted.revision, 40).is_err());
        assert!(store.set_progress(&task.id, deleted.revision, 80).is_err());
        assert!(store
            .list_blocks_range("2026-11-03", "2026-11-03")
            .unwrap()
            .is_empty());
        assert!(store
            .update_block(
                &block.id,
                "2026-11-03T11:00",
                "2026-11-03T12:00",
                block.revision
            )
            .is_err());
        assert!(store.delete_block(&block.id, block.revision).is_err());
        assert!(store
            .create_block(
                &task.id,
                "2026-11-03T11:00",
                "2026-11-03T12:00",
                "trash-block2"
            )
            .is_err());
        assert!(store.set_deadline(&task.id, "2026-11-06").is_err());
        assert!(store.clear_deadline(&task.id).is_err());
        assert!(store.set_reminder_mode(&task.id, "C").is_err());
        assert!(store.due_reminders("2026-11-03").unwrap().is_empty());
        drop(store);
        let store = TaskStore::open_at(&directory).unwrap();
        let restored = store.restore(&task.id, deleted.revision).unwrap();
        assert_eq!((restored.progress, restored.pool.as_str()), (40, "todo"));
        assert!(store.list_trash().unwrap().is_empty());
        assert_eq!(store.list_blocks(&task.id).unwrap(), vec![block]);
        assert_eq!(
            store.list_deadlines().unwrap()[0].deadline_date,
            "2026-11-05"
        );
        assert_eq!(
            history_of(&directory.join(DATABASE_FILE_NAME), &task.id),
            before_history
        );
        assert!(store.codex_grants().unwrap().is_empty());
    }

    #[test]
    fn trash_rejects_stale_revision_and_rolls_back_partial_failure() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let task = store.create("trash-fail", "删除冲突", "").unwrap();
        let newer = store.set_progress(&task.id, task.revision, 50).unwrap();
        assert_eq!(
            store.trash(&task.id, task.revision).unwrap_err().code,
            "CONFLICT"
        );
        store.codex_set_grant(&task.id, true).unwrap();
        let connection = Connection::open(directory.join(DATABASE_FILE_NAME)).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_trash BEFORE INSERT ON task_trash BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        assert!(store.trash(&task.id, newer.revision).is_err());
        assert_eq!(store.list().unwrap(), vec![newer]);
        assert!(store.list_trash().unwrap().is_empty());
        assert_eq!(store.codex_grants().unwrap(), vec![task.id]);
    }

    #[test]
    fn trash_upgrade_from_v11_and_backup_restore_keep_membership() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..11], 11).unwrap();
        connection.execute("INSERT INTO tasks (id, creation_key, title, description, pool) VALUES ('old-task', 'old-key', '旧任务', '', 'todo')", []).unwrap();
        drop(connection);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        let task = store.list().unwrap().remove(0);
        let task = store.trash(&task.id, task.revision).unwrap();
        let backup = directory.join("trash-backup.sqlite3");
        crate::backup::create_backup(&directory, &backup).unwrap();
        let inspection = crate::backup::inspect_backup(&backup).unwrap();
        assert_eq!(inspection.archived, 0);
        store.restore(&task.id, task.revision).unwrap();
        crate::backup::restore_backup(&directory, &backup).unwrap();
        assert_eq!(store.list_trash().unwrap().len(), 1);
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn study_schema_upgrades_v12_without_changing_existing_tasks() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..12], 12).unwrap();
        connection
            .execute(
                "INSERT INTO tasks (id, creation_key, title, description, pool, progress) \
             VALUES ('v12-task', 'v12-key', '旧任务', '', 'today', 60)",
                [],
            )
            .unwrap();
        drop(connection);
        assert!(!table_exists(&path, "study_sessions"));

        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert_eq!(count(&path, "study_sessions"), 0);
        let tasks = store.list().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            (
                tasks[0].id.as_str(),
                tasks[0].pool.as_str(),
                tasks[0].progress
            ),
            ("v12-task", "today", 60)
        );
    }

    #[test]
    fn study_v14_upgrade_keeps_sessions_schedule_and_adds_crash_recovery() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..13], 13).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, pool) VALUES ('v13-v14-task', 'v13-v14-key', '保留排期', '', 'todo')", [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_blocks (id, task_id, start_at, end_at, revision, creation_key, elapsed_minutes) \
             VALUES ('v13-v14-block', 'v13-v14-task', '2027-02-01T22:00', '2027-02-01T23:00', 1, 'v13-v14-block-key', 60)", [],
        ).unwrap();
        connection.execute(
            "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
             VALUES ('v13-v14-study', 'stopwatch', NULL, 1790000000000, 1790000005000, 1)", [],
        ).unwrap();
        drop(connection);

        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        store.with_connection(|connection| {
            connection.execute("UPDATE task_blocks SET end_at='2027-02-03T02:00', elapsed_minutes=1680 WHERE id='v13-v14-block'", [])
                .map_err(|error| TaskError::storage("update expanded duration test row", error))?;
            Ok(())
        }).unwrap();
        let connection = Connection::open(&path).unwrap();
        let (blocks, source, session_note, active_table): (i64, String, Option<String>, i64) = connection.query_row(
            "SELECT (SELECT count(*) FROM task_blocks), \
                    (SELECT source FROM study_sessions WHERE id='v13-v14-study'), \
                    (SELECT note FROM study_sessions WHERE id='v13-v14-study'), \
                    (SELECT count(*) FROM sqlite_master WHERE type='table' AND name='active_study_stopwatch')",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).unwrap();
        assert_eq!(
            (
                blocks,
                source.as_str(),
                session_note.as_deref(),
                active_table
            ),
            (1, "timer", None, 1)
        );
        let block = store.list_blocks("v13-v14-task").unwrap().pop().unwrap();
        assert_eq!(block.elapsed_minutes, Some(1680));
        assert_eq!(
            connection
                .query_row(
                    "SELECT id FROM study_sessions WHERE id='v13-v14-study'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            "v13-v14-study"
        );
    }

    #[test]
    fn study_v12_and_v13_backups_restore_then_upgrade_without_changing_sources() {
        for version in [12_usize, 13] {
            let source = isolated_dir();
            let path = source.join(DATABASE_FILE_NAME);
            let mut connection = Connection::open(&path).unwrap();
            TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..version], version as i64)
                .unwrap();
            connection
                .execute(
                    "INSERT INTO tasks (id, creation_key, title, description, pool, progress) \
                 VALUES ('old-study-task', 'old-study-key', '升级前任务', '', 'today', 60)",
                    [],
                )
                .unwrap();
            if version == 13 {
                connection.execute(
                    "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
                     VALUES ('old-study-session', 'stopwatch', NULL, 1790000000000, 1790000005000, 1)", [],
                ).unwrap();
            }
            connection.close().unwrap();
            let original = fs::read(&path).unwrap();
            let backup = source.join("old-study-backup.sqlite3");
            crate::backup::create_backup(&source, &backup).unwrap();
            assert_eq!(fs::read(&path).unwrap(), original);
            let backup_bytes = fs::read(&backup).unwrap();
            assert_eq!(
                crate::backup::inspect_backup(&backup)
                    .unwrap()
                    .schema_version,
                version as i64
            );

            let destination = isolated_dir();
            let live = TaskStore::open_at(&destination).unwrap();
            live.create("discard-after-restore", "恢复前的新任务", "")
                .unwrap();
            let report = crate::backup::restore_backup(&destination, &backup).unwrap();
            assert_eq!(report.schema_version, version as i64);
            assert_eq!(
                user_version(&destination.join(DATABASE_FILE_NAME)),
                version as i64
            );

            let upgraded = TaskStore::open_at(&destination).unwrap();
            let tasks = upgraded.list().unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(
                (tasks[0].id.as_str(), tasks[0].progress),
                ("old-study-task", 60)
            );
            upgraded.with_connection(|connection| {
                let sessions: i64 = connection.query_row("SELECT count(*) FROM study_sessions", [], |row| row.get(0)).unwrap();
                assert_eq!(sessions, if version == 13 { 1 } else { 0 });
                if version == 13 {
                    let metadata: (String, Option<String>, i64) = connection.query_row(
                        "SELECT source, note, ended_at_ms-started_at_ms FROM study_sessions WHERE id='old-study-session'",
                        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    ).unwrap();
                    assert_eq!(metadata, ("timer".into(), None, 5000));
                }
                let active: i64 = connection.query_row("SELECT count(*) FROM active_study_stopwatch", [], |row| row.get(0)).unwrap();
                assert_eq!(active, 0);
                Ok(())
            }).unwrap();
            assert_eq!(
                user_version(&destination.join(DATABASE_FILE_NAME)),
                SCHEMA_VERSION
            );
            assert_eq!(fs::read(&backup).unwrap(), backup_bytes);
            assert_eq!(fs::read(&path).unwrap(), original);
        }
    }

    #[test]
    fn study_old_backup_upgrade_failure_preserves_current_tasks_and_grants() {
        for version in [12_usize, 13] {
            let source = isolated_dir();
            let backup = source.join("conflicting-study-backup.sqlite3");
            let mut connection = Connection::open(&backup).unwrap();
            TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..version], version as i64)
                .unwrap();
            connection
                .execute(
                    "INSERT INTO tasks (id, creation_key, title, description, pool) \
                 VALUES ('old-conflict-task', 'old-conflict-key', '无法升级的旧备份', '', 'todo')",
                    [],
                )
                .unwrap();
            // This is a readable old backup, but 014 cannot create its table.
            connection.execute_batch("CREATE TABLE task_progress_events (marker TEXT); INSERT INTO task_progress_events VALUES ('source');").unwrap();
            connection.close().unwrap();
            assert_eq!(
                crate::backup::inspect_backup(&backup)
                    .unwrap()
                    .schema_version,
                version as i64
            );
            let source_bytes = fs::read(&backup).unwrap();

            let directory = isolated_dir();
            let store = TaskStore::open_at(&directory).unwrap();
            let task = store
                .create("keep-current", "必须保留的当前任务", "当前描述")
                .unwrap();
            store.codex_set_grant(&task.id, true).unwrap();
            let current_tasks = store.list().unwrap();
            let current_grants = store.codex_grants().unwrap();
            let live = directory.join(DATABASE_FILE_NAME);
            let current_bytes = fs::read(&live).unwrap();

            let error = crate::backup::restore_backup(&directory, &backup).unwrap_err();
            assert_eq!(error.code, "RESTORE_UPGRADE_FAILED");
            assert!(error.message.contains("未替换当前数据"));
            assert_eq!(fs::read(&live).unwrap(), current_bytes);
            assert_eq!(fs::read(&backup).unwrap(), source_bytes);
            assert_eq!(store.list().unwrap(), current_tasks);
            assert_eq!(store.codex_grants().unwrap(), current_grants);
            assert_eq!(user_version(&live), SCHEMA_VERSION);
            assert!(!directory.join("tasks.incoming.sqlite3").exists());
            assert!(!directory.join("tasks.incoming.sqlite3-journal").exists());
            assert!(!directory.join("tasks.outgoing.sqlite3").exists());
            assert!(store
                .create("after-rejected-restore", "恢复拒绝后仍可写入", "")
                .is_ok());
        }
    }

    #[test]
    fn study_v14_failure_rolls_back_both_upgrade_paths_and_can_retry() {
        for version in [12_usize, 13] {
            let directory = isolated_dir();
            let path = directory.join(DATABASE_FILE_NAME);
            let mut connection = Connection::open(&path).unwrap();
            TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..version], version as i64)
                .unwrap();
            connection
                .execute(
                    "INSERT INTO tasks (id, creation_key, title, description, pool) \
                 VALUES ('rollback-task', 'rollback-key', '保留任务和排期', '', 'todo')",
                    [],
                )
                .unwrap();
            connection.execute(
                "INSERT INTO task_blocks (id, task_id, start_at, end_at, revision, elapsed_minutes) \
                 VALUES ('rollback-block', 'rollback-task', '2026-11-18T09:00', '2026-11-18T10:00', 1, 60)", [],
            ).unwrap();
            if version == 13 {
                connection.execute(
                    "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
                     VALUES ('rollback-study', 'stopwatch', NULL, 1790000000000, 1790000005000, 1)", [],
                ).unwrap();
            }
            let block_schema: String = connection
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='task_blocks'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            // Fail late in 014, after its ALTERs and task_blocks replacement.
            connection.execute_batch("CREATE TABLE task_progress_events (marker TEXT); INSERT INTO task_progress_events VALUES ('keep');").unwrap();
            connection.close().unwrap();
            assert_eq!(
                TaskStore::open_at(&directory).err().unwrap().code,
                "STORAGE"
            );
            assert_eq!(user_version(&path), version as i64);
            assert!(!table_exists(&path, "active_study_stopwatch"));
            assert!(!table_exists(&path, "task_blocks_v14"));
            assert_eq!(table_exists(&path, "study_sessions"), version == 13);
            let connection = Connection::open(&path).unwrap();
            let restored_schema: String = connection
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE type='table' AND name='task_blocks'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(restored_schema, block_schema);
            assert_eq!(count(&path, "tasks"), 1);
            assert_eq!(count(&path, "task_blocks"), 1);
            if version == 13 {
                assert_eq!(count(&path, "study_sessions"), 1);
                assert!(connection
                    .prepare("SELECT source FROM study_sessions")
                    .is_err());
            }
            let marker: String = connection
                .query_row("SELECT marker FROM task_progress_events", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(marker, "keep");
            connection
                .execute_batch("DROP TABLE task_progress_events;")
                .unwrap();
            connection.close().unwrap();
            let upgraded = TaskStore::open_at(&directory).unwrap();
            assert_eq!(user_version(&path), SCHEMA_VERSION);
            assert_eq!(upgraded.list().unwrap().len(), 1);
            assert_eq!(upgraded.list_blocks("rollback-task").unwrap().len(), 1);
            assert_eq!(
                count(&path, "study_sessions"),
                if version == 13 { 1 } else { 0 }
            );
        }
    }

    fn isolated_dir() -> PathBuf {
        let parent = PathBuf::from(
            env::var_os("EP09_TEST_DIR")
                .expect("EP09_TEST_DIR must be an isolated existing directory"),
        );
        assert!(parent.is_absolute() && parent.is_dir());
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = parent.join(format!("test-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        directory
    }

    fn history(path: &Path) -> Vec<(i64, String, String, String)> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = {
            let mut statement = connection
                .prepare(
                    "SELECT revision, kind, title, description FROM task_history ORDER BY revision",
                )
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        result
    }

    fn history_of(path: &Path, id: &str) -> Vec<(i64, String, String, String)> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = {
            let mut statement = connection.prepare(
                "SELECT revision, kind, title, description FROM task_history WHERE task_id = ?1 ORDER BY revision"
            ).unwrap();
            let rows = statement
                .query_map([id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        result
    }

    fn record(path: &Path, id: &str) -> (String, i64, i64, String, String, String) {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = connection.query_row(
            "SELECT pool, revision, progress, title, description, updated_at FROM tasks WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        ).unwrap();
        connection.close().unwrap();
        result
    }

    fn set_progress(path: &Path, id: &str, progress: i64) {
        let connection = Connection::open(path).unwrap();
        assert_eq!(
            connection
                .execute(
                    "UPDATE tasks SET progress = ?1 WHERE id = ?2",
                    params![progress, id]
                )
                .unwrap(),
            1
        );
        connection.close().unwrap();
    }

    /// The full stored row, so a progress write can be proven to leave everything
    /// except `progress`, `revision` and `updated_at` untouched.
    fn snapshot(
        path: &Path,
        id: &str,
    ) -> (String, i64, i64, String, String, String, String, String) {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = connection.query_row(
            "SELECT pool, revision, progress, title, description, created_at, updated_at, creation_key FROM tasks WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
        ).unwrap();
        connection.close().unwrap();
        result
    }

    /// The full stored row including the archive marker, so archive and restore can
    /// be proven to leave every unrelated field untouched.
    fn full_record(
        path: &Path,
        id: &str,
    ) -> (
        String,
        i64,
        i64,
        String,
        String,
        Option<String>,
        String,
        String,
    ) {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = connection.query_row(
            "SELECT pool, revision, progress, title, description, archived_at, created_at, updated_at FROM tasks WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?)),
        ).unwrap();
        connection.close().unwrap();
        result
    }

    fn notes_rows(path: &Path) -> Vec<(String, String, String, String, String)> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = {
            let mut statement = connection
                .prepare("SELECT id, title, body, created_at, updated_at FROM notes ORDER BY rowid")
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        result
    }

    fn database_version(path: &Path) -> i64 {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let version = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        connection.close().unwrap();
        version
    }

    fn database_app_id(path: &Path) -> i64 {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let app_id = connection
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .unwrap();
        connection.close().unwrap();
        app_id
    }

    fn has_archive_column(path: &Path) -> bool {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let exists = {
            let mut statement = connection.prepare("PRAGMA table_info(tasks)").unwrap();
            let columns = statement
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap();
            let found = columns
                .map(|row| row.unwrap())
                .any(|column| column == "archived_at");
            found
        };
        connection.close().unwrap();
        exists
    }

    /// Creates a real version-1 content database (001 only) with three tasks and
    /// their history, so the upgrade path can be exercised without the new code
    /// ever writing the v1 file first.
    fn v1_database(directory: &Path) -> PathBuf {
        let path = directory.join("tasks.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATION_001).unwrap();
        let rows = [
            (
                "v1-todo",
                "v1-key-todo",
                "旧待办",
                "旧待办描述",
                0,
                "todo",
                2,
                "2026-01-01T00:00:00.000Z",
            ),
            (
                "v1-today",
                "v1-key-today",
                "旧今日",
                "旧今日描述",
                40,
                "today",
                1,
                "2026-01-02T00:00:00.000Z",
            ),
            (
                "v1-must",
                "v1-key-must",
                "旧必做",
                "旧必做描述",
                100,
                "must",
                1,
                "2026-01-03T00:00:00.000Z",
            ),
        ];
        for (id, key, title, description, progress, pool, revision, created_at) in rows {
            connection.execute(
                "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
                params![id, key, title, description, progress, pool, revision, created_at],
            ).unwrap();
        }
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('v1-todo', 1, 'created', '旧待办', '旧待办描述')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('v1-todo', 2, 'edited', '旧待办', '旧待办描述')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('v1-today', 1, 'created', '旧今日', '旧今日描述')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('v1-must', 1, 'created', '旧必做', '旧必做描述')",
            [],
        ).unwrap();
        connection.close().unwrap();
        path
    }

    fn v1_records(path: &Path) -> Vec<(String, i64, i64, String, String, String, String, String)> {
        ["v1-todo", "v1-today", "v1-must"]
            .iter()
            .map(|id| snapshot(path, id))
            .collect()
    }

    fn v1_history(path: &Path) -> Vec<Vec<(i64, String, String, String)>> {
        ["v1-todo", "v1-today", "v1-must"]
            .iter()
            .map(|id| history_of(path, id))
            .collect()
    }

    fn count(path: &Path, table: &str) -> i64 {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result: i64 = connection
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        connection.close().unwrap();
        result
    }

    fn user_version(path: &Path) -> i64 {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        connection.close().unwrap();
        result
    }

    fn application_id(path: &Path) -> i64 {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result: i64 = connection
            .query_row("PRAGMA application_id", [], |row| row.get(0))
            .unwrap();
        connection.close().unwrap();
        result
    }

    fn columns(path: &Path, table: &str) -> Vec<String> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = {
            let mut statement = connection
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap();
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        result
    }

    fn table_exists(path: &Path, table: &str) -> bool {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        connection.close().unwrap();
        count == 1
    }

    fn converted_at_of(path: &Path, id: &str) -> Option<String> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = connection
            .query_row(
                "SELECT converted_at FROM tasks WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        connection.close().unwrap();
        result
    }

    fn app_meta(path: &Path, key: &str) -> Option<String> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let result = connection
            .query_row("SELECT value FROM app_meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .unwrap();
        connection.close().unwrap();
        result
    }

    /// Writes the watermark directly, the way a previous run days ago would have
    /// left it. Settlement tests never have to move the system clock.
    fn set_settled_date(path: &Path, date: &str) {
        let connection = Connection::open(path).unwrap();
        connection
            .execute(
                "INSERT INTO app_meta (key, value) VALUES ('last_settled_date', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [date],
            )
            .unwrap();
        connection.close().unwrap();
    }

    /// Creates a real version-3 content database (001 + 002 + 003) so the final
    /// upgrade step can be exercised without this build writing a v3 file.
    fn v3_database(directory: &Path) -> PathBuf {
        let path = v1_database(directory);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATION_002).unwrap();
        connection.execute_batch(MIGRATION_003).unwrap();
        connection.close().unwrap();
        path
    }

    fn today_task(store: &TaskStore, key: &str, title: &str, progress: i64) -> Task {
        let seed = store.create(key, title, "描述").unwrap();
        let task = store.move_to(&seed.id, "today", seed.revision).unwrap();
        if progress == 0 {
            task
        } else {
            store
                .set_progress(&task.id, task.revision, progress)
                .unwrap()
        }
    }

    fn schedule_block_from_utc_interval(
        store: &TaskStore,
        task_id: &str,
        zone: &str,
        key: &str,
        start_seconds: i64,
        end_seconds: i64,
    ) -> TaskBlock {
        let (start_at, start_occurrence) = local_wall_at_timestamp(start_seconds).unwrap();
        let (end_at, end_occurrence) = local_wall_at_timestamp(end_seconds).unwrap();
        store
            .create_block_with_time(
                task_id,
                &start_at,
                &end_at,
                key,
                start_occurrence.as_deref(),
                end_occurrence.as_deref(),
                Some(zone),
            )
            .unwrap()
    }

    #[test]
    fn create_edit_close_and_reopen_keep_identity_and_history() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "写周报", "初稿\n细节").unwrap();
        assert_eq!(
            (created.progress, created.pool.as_str(), created.revision),
            (0, "todo", 1)
        );
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        let edited = store
            .edit(&created.id, created.revision, "写周报（更新）", "新描述")
            .unwrap();
        assert_eq!(edited.id, created.id);
        assert_eq!(edited.revision, 2);
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![edited.clone()]);
        assert_eq!(reopened.find_creation("intent-1").unwrap(), Some(edited));
        assert_eq!(
            history(&directory.join("tasks.sqlite3")),
            vec![
                (1, "created".into(), "写周报".into(), "初稿\n细节".into()),
                (2, "edited".into(), "写周报（更新）".into(), "新描述".into()),
            ]
        );
        println!(
            "PERSISTENCE_DIR={} TASK_ID={} PROGRESS=0 REOPEN=PASS",
            directory.display(),
            created.id
        );
    }

    #[test]
    fn same_submission_is_idempotent_but_same_title_can_be_created_twice() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let first = store.create("intent-1", "相同名称", "内容").unwrap();
        let repeated = store.create("intent-1", "相同名称", "内容").unwrap();
        assert_eq!(repeated.id, first.id);
        let second = store.create("intent-2", "相同名称", "内容").unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(store.list().unwrap().len(), 2);
        assert_eq!(
            store
                .create("intent-1", "不同内容", "内容")
                .unwrap_err()
                .code,
            "TOKEN_CONFLICT"
        );
        let edited = store.edit(&first.id, 1, "后来修改", "内容").unwrap();
        assert_eq!(
            store.create("intent-1", "相同名称", "内容").unwrap(),
            edited
        );
        assert_eq!(store.list().unwrap().len(), 2);
    }

    #[test]
    fn invalid_input_and_unrecognized_existing_files_are_not_written() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(
            store.create("intent", " \n\t", "正文").unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .create("intent", "标题", "bad\0text")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store.create("", "标题", "正文").unwrap_err().code,
            "VALIDATION"
        );
        assert!(store.list().unwrap().is_empty());

        let other = isolated_dir();
        let foreign = other.join("tasks.sqlite3");
        let connection = Connection::open(&foreign).unwrap();
        connection.execute_batch("CREATE TABLE untouched (value TEXT); INSERT INTO untouched VALUES ('original'); PRAGMA user_version = 1;").unwrap();
        connection.close().unwrap();
        let before = fs::read(&foreign).unwrap();
        assert_eq!(TaskStore::open_at(&other).unwrap_err().code, "STORAGE");
        assert_eq!(fs::read(&foreign).unwrap(), before);
    }

    #[test]
    fn stale_edit_and_repeated_edit_do_not_overwrite_successful_content() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let original = store.create("intent", "旧标题", "旧内容").unwrap();
        let saved = store.edit(&original.id, 1, "新标题", "新内容").unwrap();
        assert_eq!(
            store
                .edit(&original.id, 1, "覆盖", "过期内容")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            store
                .edit(&original.id, 1, "新标题", "新内容")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(store.list().unwrap(), vec![saved]);
        assert_eq!(history(&directory.join("tasks.sqlite3")).len(), 2);
    }

    #[test]
    fn failed_history_write_rolls_back_create_and_edit() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let path = directory.join("tasks.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_create BEFORE INSERT ON task_history WHEN NEW.kind = 'created' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store.create("intent-1", "标题", "内容").unwrap_err().code,
            "STORAGE"
        );
        assert!(store.list().unwrap().is_empty());
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_create;")
            .unwrap();
        connection.close().unwrap();
        let original = store.create("intent-2", "原标题", "原内容").unwrap();
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_edit BEFORE INSERT ON task_history WHEN NEW.kind = 'edited' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .edit(&original.id, 1, "新标题", "新内容")
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(store.list().unwrap(), vec![original]);
        assert_eq!(history(&path).len(), 1);
    }

    #[test]
    fn concurrent_same_submission_creates_one_task() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store.create("same-intent", "并发任务", "描述").unwrap()
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(results[0].id, results[1].id);
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(history(&directory.join("tasks.sqlite3")).len(), 1);
    }

    #[test]
    fn list_returns_all_three_pools_newest_created_first() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let first = store.create("intent-1", "第一个", "内容一").unwrap();
        let second = store.create("intent-2", "第二个", "内容二").unwrap();
        let third = store.create("intent-3", "第三个", "内容三").unwrap();
        let second = store.move_to(&second.id, "today", second.revision).unwrap();
        let first = store.move_to(&first.id, "must", first.revision).unwrap();
        let listed = store.list().unwrap();
        assert_eq!(listed, vec![third, second.clone(), first.clone()]);
        let pools: Vec<&str> = listed.iter().map(|task| task.pool.as_str()).collect();
        assert_eq!(pools, vec!["todo", "today", "must"]);
        println!(
            "LIST_COUNT={} POOLS={pools:?} ORDER={:?}",
            listed.len(),
            listed
                .iter()
                .map(|task| task.title.as_str())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn create_move_reopen_keeps_task_in_target_pool() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "写周报", "初稿\n细节").unwrap();
        let moved = store
            .move_to(&created.id, "today", created.revision)
            .unwrap();
        assert_eq!(
            (
                moved.id.as_str(),
                moved.title.as_str(),
                moved.description.as_str()
            ),
            (created.id.as_str(), "写周报", "初稿\n细节")
        );
        assert_eq!(
            (moved.progress, moved.pool.as_str(), moved.revision),
            (0, "today", 2)
        );
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![moved.clone()]);
        assert_eq!(
            reopened.find_creation("intent-1").unwrap(),
            Some(moved.clone())
        );
        let (pool, revision, progress, title, description, _updated_at) =
            record(&directory.join("tasks.sqlite3"), &created.id);
        assert_eq!((pool.as_str(), revision, progress), ("today", 2, 0));
        assert_eq!(
            (title.as_str(), description.as_str()),
            ("写周报", "初稿\n细节")
        );
        println!(
            "PERSISTENCE_DIR={} TASK_ID={} POOL={pool} REVISION={revision} REOPEN=PASS",
            directory.display(),
            created.id
        );
    }

    #[test]
    fn tasks_move_between_pools_and_repeated_move_is_a_no_op() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let in_today = store
            .move_to(&created.id, "today", created.revision)
            .unwrap();
        let in_must = store
            .move_to(&in_today.id, "must", in_today.revision)
            .unwrap();
        let back = store
            .move_to(&in_must.id, "today", in_must.revision)
            .unwrap();
        assert_eq!(
            (back.id.as_str(), back.pool.as_str(), back.revision),
            (created.id.as_str(), "today", 4)
        );
        assert_eq!(
            (
                back.title.as_str(),
                back.description.as_str(),
                back.progress
            ),
            ("任务", "描述", 0)
        );
        let before_repeat = record(&path, &created.id);
        assert_eq!(
            store.move_to(&back.id, "today", back.revision).unwrap(),
            back
        );
        assert_eq!(record(&path, &created.id), before_repeat);
        assert_eq!(store.list().unwrap(), vec![back]);
        println!("CROSS_POOL_ROUND_TRIP=3 MOVES FINAL_POOL=today REVISION=4 REPEAT_MOVE=NO_OP");
    }

    #[test]
    fn completed_task_can_move_and_keeps_progress() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "已完成任务", "内容").unwrap();
        set_progress(&path, &created.id, 100);
        assert_eq!(store.list().unwrap()[0].progress, 100);
        let moved = store
            .move_to(&created.id, "must", created.revision)
            .unwrap();
        assert_eq!(
            (moved.progress, moved.pool.as_str(), moved.revision),
            (100, "must", 2)
        );
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![moved]);
        let (pool, revision, progress, _title, _description, _updated_at) =
            record(&path, &created.id);
        assert_eq!((pool.as_str(), revision, progress), ("must", 2, 100));
        println!("COMPLETED_MOVE=PROGRESS_100 POOL={pool} REVISION={revision} PROGRESS={progress}");
    }

    #[test]
    fn invalid_pool_and_invalid_identity_are_rejected_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let before = record(&path, &created.id);
        for pool in ["someday", "TODO", " todo", "must ", "", "全部"] {
            assert_eq!(
                store
                    .move_to(&created.id, pool, created.revision)
                    .unwrap_err()
                    .code,
                "VALIDATION"
            );
        }
        assert_eq!(
            store
                .move_to("", "today", created.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store.move_to(&created.id, "today", 0).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .move_to("missing-id", "today", created.revision)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(record(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![created]);
        println!(
            "INVALID_POOL=REJECTED WRITES=0 POOL={} REVISION={}",
            before.0, before.1
        );
    }

    #[test]
    fn stale_revision_move_conflicts_and_leaves_record_intact() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let moved = store
            .move_to(&created.id, "today", created.revision)
            .unwrap();
        let after_move = record(&path, &created.id);
        assert_eq!(
            store
                .move_to(&created.id, "must", created.revision)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(record(&path, &created.id), after_move);
        let moved_to_must = store.move_to(&moved.id, "must", moved.revision).unwrap();
        let after_second_move = record(&path, &created.id);
        assert_eq!(
            store
                .move_to(&created.id, "today", moved.revision)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            store
                .move_to(&created.id, "today", created.revision)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(record(&path, &created.id), after_second_move);
        assert_eq!(store.list().unwrap(), vec![moved_to_must]);
        assert_eq!(
            (after_second_move.0.as_str(), after_second_move.1),
            ("must", 3)
        );
        println!(
            "STALE_MOVE=CONFLICT POOL={} REVISION={} UNCHANGED=PASS",
            after_second_move.0, after_second_move.1
        );
    }

    #[test]
    fn failed_move_rolls_back_and_writes_nothing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let before = record(&path, &created.id);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_move BEFORE UPDATE ON tasks WHEN NEW.pool = 'must' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .move_to(&created.id, "must", created.revision)
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(record(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_move;")
            .unwrap();
        connection.close().unwrap();
        let moved = store
            .move_to(&created.id, "must", created.revision)
            .unwrap();
        assert_eq!((moved.pool.as_str(), moved.revision), ("must", 2));
        println!(
            "FAILED_MOVE=STORAGE POOL={} REVISION={} PARTIAL_WRITE=NONE",
            before.0, before.1
        );
    }

    #[test]
    fn editing_tasks_in_today_and_must_pools_keeps_pool_and_history() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();

        let created_today = store
            .create("intent-today", "今日任务", "今日原描述")
            .unwrap();
        let moved_today = store
            .move_to(&created_today.id, "today", created_today.revision)
            .unwrap();
        let edited_today = store
            .edit(
                &moved_today.id,
                moved_today.revision,
                "今日任务（已编辑）",
                "今日新描述",
            )
            .unwrap();
        assert_eq!(
            (
                edited_today.pool.as_str(),
                edited_today.revision,
                edited_today.progress
            ),
            ("today", 3, 0)
        );
        assert_eq!(
            (
                edited_today.title.as_str(),
                edited_today.description.as_str()
            ),
            ("今日任务（已编辑）", "今日新描述")
        );
        let (pool, revision, progress, title, description, _updated_at) =
            record(&path, &created_today.id);
        assert_eq!((pool.as_str(), revision, progress), ("today", 3, 0));
        assert_eq!(
            (title.as_str(), description.as_str()),
            ("今日任务（已编辑）", "今日新描述")
        );
        assert_eq!(
            history_of(&path, &created_today.id),
            vec![
                (1, "created".into(), "今日任务".into(), "今日原描述".into()),
                (
                    3,
                    "edited".into(),
                    "今日任务（已编辑）".into(),
                    "今日新描述".into()
                ),
            ]
        );

        let created_must = store
            .create("intent-must", "必做任务", "必做原描述")
            .unwrap();
        set_progress(&path, &created_must.id, 100);
        let moved_must = store
            .move_to(&created_must.id, "must", created_must.revision)
            .unwrap();
        let edited_must = store
            .edit(
                &moved_must.id,
                moved_must.revision,
                "必做任务（已编辑）",
                "必做新描述",
            )
            .unwrap();
        assert_eq!(
            (
                edited_must.pool.as_str(),
                edited_must.revision,
                edited_must.progress
            ),
            ("must", 3, 100)
        );
        let (pool, revision, progress, title, description, _updated_at) =
            record(&path, &created_must.id);
        assert_eq!((pool.as_str(), revision, progress), ("must", 3, 100));
        assert_eq!(
            (title.as_str(), description.as_str()),
            ("必做任务（已编辑）", "必做新描述")
        );
        assert_eq!(
            history_of(&path, &created_must.id),
            vec![
                (1, "created".into(), "必做任务".into(), "必做原描述".into()),
                (
                    3,
                    "edited".into(),
                    "必做任务（已编辑）".into(),
                    "必做新描述".into()
                ),
            ]
        );

        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![edited_must, edited_today]);
        println!("EDIT_TODAY=OK EDIT_MUST=OK POOL_UNCHANGED=PASS HISTORY=PASS REOPEN=PASS");
    }

    #[test]
    fn stale_revision_edit_of_moved_task_conflicts_without_touching_record_or_history() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "原任务", "原描述").unwrap();
        let moved = store
            .move_to(&created.id, "today", created.revision)
            .unwrap();
        let before = record(&path, &created.id);
        let history_before = history_of(&path, &created.id);
        assert_eq!(
            history_before,
            vec![(1, "created".into(), "原任务".into(), "原描述".into())]
        );

        assert_eq!(
            store
                .edit(&created.id, created.revision, "过期修改", "过期描述")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            store
                .edit(&created.id, moved.revision, " \n\t", "空标题")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(record(&path, &created.id), before);
        assert_eq!(history_of(&path, &created.id), history_before);
        assert_eq!(store.list().unwrap(), vec![moved.clone()]);

        let edited = store
            .edit(&moved.id, moved.revision, "今日新标题", "今日新描述")
            .unwrap();
        let after = record(&path, &created.id);
        assert_eq!((after.0.as_str(), after.1), ("today", 3));
        let history_after = vec![
            (1, "created".into(), "原任务".into(), "原描述".into()),
            (3, "edited".into(), "今日新标题".into(), "今日新描述".into()),
        ];
        assert_eq!(history_of(&path, &created.id), history_after);

        assert_eq!(
            store
                .edit(&edited.id, edited.revision, "今日新标题", "今日新描述")
                .unwrap(),
            edited
        );
        assert_eq!(
            store
                .edit(&created.id, moved.revision, "再次过期", "再次过期")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(record(&path, &created.id), after);
        assert_eq!(history_of(&path, &created.id), history_after);
        assert_eq!(store.list().unwrap(), vec![edited]);
        println!(
            "STALE_EDIT_NON_TODO=CONFLICT INVALID_TITLE=VALIDATION HISTORY_ROWS=2 UNCHANGED=PASS"
        );
    }

    #[test]
    fn progress_zero_hundred_and_reopen_keep_pool_content_and_history() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "进度任务", "进度描述").unwrap();
        let before = snapshot(&path, &created.id);

        thread::sleep(std::time::Duration::from_millis(15));
        let at_fifty = store
            .set_progress(&created.id, created.revision, 50)
            .unwrap();
        assert_eq!(
            (at_fifty.progress, at_fifty.revision, at_fifty.pool.as_str()),
            (50, 2, "todo")
        );
        assert_eq!(
            (at_fifty.title.as_str(), at_fifty.description.as_str()),
            ("进度任务", "进度描述")
        );
        let after = snapshot(&path, &created.id);
        assert_eq!(
            (
                after.0.as_str(),
                after.3.as_str(),
                after.4.as_str(),
                after.5.as_str(),
                after.7.as_str()
            ),
            (
                before.0.as_str(),
                before.3.as_str(),
                before.4.as_str(),
                before.5.as_str(),
                before.7.as_str()
            )
        );
        assert_eq!((after.1, after.2), (2, 50));
        assert_ne!(after.6, before.6);
        assert_eq!(
            history_of(&path, &created.id),
            vec![(1, "created".into(), "进度任务".into(), "进度描述".into())]
        );

        let at_zero = store
            .set_progress(&at_fifty.id, at_fifty.revision, 0)
            .unwrap();
        assert_eq!(
            (at_zero.progress, at_zero.revision, at_zero.pool.as_str()),
            (0, 3, "todo")
        );
        let at_hundred = store
            .set_progress(&at_zero.id, at_zero.revision, 100)
            .unwrap();
        assert_eq!(
            (
                at_hundred.progress,
                at_hundred.revision,
                at_hundred.pool.as_str()
            ),
            (100, 4, "todo")
        );

        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![at_hundred.clone()]);
        let (pool, revision, progress, title, description, _created_at, _updated_at, _key) =
            snapshot(&path, &created.id);
        assert_eq!((pool.as_str(), revision, progress), ("todo", 4, 100));
        assert_eq!(
            (title.as_str(), description.as_str()),
            ("进度任务", "进度描述")
        );
        println!("PROGRESS_0_50_100=PASS POOL=todo REVISION={revision} PROGRESS={progress} REOPEN=PASS HISTORY_ROWS=1");
    }

    #[test]
    fn progress_is_editable_in_todo_today_and_must_pool() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let todo = store.create("intent-todo", "待办进度", "内容").unwrap();
        let today_seed = store.create("intent-today", "今日进度", "内容").unwrap();
        let today = store
            .move_to(&today_seed.id, "today", today_seed.revision)
            .unwrap();
        let must_seed = store.create("intent-must", "必做进度", "内容").unwrap();
        let must = store
            .move_to(&must_seed.id, "must", must_seed.revision)
            .unwrap();

        let todo_done = store.set_progress(&todo.id, todo.revision, 100).unwrap();
        assert_eq!(
            (
                todo_done.pool.as_str(),
                todo_done.progress,
                todo_done.revision
            ),
            ("todo", 100, 2)
        );
        let today_done = store.set_progress(&today.id, today.revision, 25).unwrap();
        assert_eq!(
            (
                today_done.pool.as_str(),
                today_done.progress,
                today_done.revision
            ),
            ("today", 25, 3)
        );
        let must_done = store.set_progress(&must.id, must.revision, 0).unwrap();
        assert_eq!(
            (
                must_done.pool.as_str(),
                must_done.progress,
                must_done.revision
            ),
            ("must", 0, 2)
        );
        let must_full = store
            .set_progress(&must_done.id, must_done.revision, 100)
            .unwrap();
        assert_eq!(
            (
                must_full.pool.as_str(),
                must_full.progress,
                must_full.revision
            ),
            ("must", 100, 3)
        );

        assert_eq!(snapshot(&path, &todo.id).0, "todo");
        assert_eq!(snapshot(&path, &today.id).0, "today");
        assert_eq!(snapshot(&path, &must.id).0, "must");
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        let listed = reopened.list().unwrap();
        assert_eq!(
            listed,
            vec![must_full.clone(), today_done.clone(), todo_done.clone()]
        );
        let summary: Vec<(&str, i64, i64)> = listed
            .iter()
            .map(|task| (task.pool.as_str(), task.progress, task.revision))
            .collect();
        assert_eq!(
            summary,
            vec![("must", 100, 3), ("today", 25, 3), ("todo", 100, 2)]
        );
        println!("PROGRESS_ANY_POOL=PASS POOLS={summary:?} REOPEN=PASS");
    }

    #[test]
    fn invalid_progress_values_and_identity_are_rejected_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let before = snapshot(&path, &created.id);
        for progress in [-1, 101, 999, i64::MIN, i64::MAX] {
            assert_eq!(
                store
                    .set_progress(&created.id, created.revision, progress)
                    .unwrap_err()
                    .code,
                "VALIDATION"
            );
        }
        for value in [
            50.5,
            -0.5,
            100.5,
            101.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(progress_from_number(value).unwrap_err().code, "VALIDATION");
        }
        assert_eq!(progress_from_number(0.0).unwrap(), 0);
        assert_eq!(progress_from_number(50.0).unwrap(), 50);
        assert_eq!(progress_from_number(100.0).unwrap(), 100);
        assert_eq!(
            store.set_progress("", 1, 50).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store.set_progress(&created.id, 0, 50).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .set_progress("missing-id", created.revision, 50)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(snapshot(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        assert_eq!(history_of(&path, &created.id).len(), 1);
        println!("INVALID_PROGRESS=REJECTED NON_INTEGER=VALIDATION WRITES=0 UNCHANGED=PASS");
    }

    #[test]
    fn stale_revision_progress_conflicts_and_keeps_the_newest_record() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let at_fifty = store
            .set_progress(&created.id, created.revision, 50)
            .unwrap();
        let after_first = snapshot(&path, &created.id);
        assert_eq!(
            store
                .set_progress(&created.id, created.revision, 60)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(snapshot(&path, &created.id), after_first);
        let at_sixty = store
            .set_progress(&at_fifty.id, at_fifty.revision, 60)
            .unwrap();
        let after_second = snapshot(&path, &created.id);
        assert_eq!((at_sixty.progress, at_sixty.revision), (60, 3));
        assert_eq!(
            store
                .set_progress(&created.id, at_fifty.revision, 70)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            store
                .set_progress(&created.id, created.revision, 70)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(snapshot(&path, &created.id), after_second);
        assert_eq!(store.list().unwrap(), vec![at_sixty]);
        println!("STALE_PROGRESS=CONFLICT PROGRESS=60 REVISION=3 UNCHANGED=PASS");
    }

    #[test]
    fn repeated_progress_is_a_no_op_that_does_not_bump_revision_or_timestamp() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let at_fifty = store
            .set_progress(&created.id, created.revision, 50)
            .unwrap();
        let before = snapshot(&path, &created.id);
        assert_eq!(
            store
                .set_progress(&at_fifty.id, at_fifty.revision, 50)
                .unwrap(),
            at_fifty
        );
        assert_eq!(snapshot(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![at_fifty]);
        println!("REPEATED_PROGRESS=NO_OP REVISION=2 UNCHANGED=PASS");
    }

    #[test]
    fn copy_snapshot_freezes_values_after_source_edit_and_stays_independent() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store.create("source-intent", "原任务", "原描述").unwrap();
        let source = store.set_progress(&source.id, source.revision, 40).unwrap();
        let frozen = CopySnapshot {
            title: "原任务".into(),
            description: "原描述".into(),
            progress: 40.0,
        };
        let changed = store
            .edit(&source.id, source.revision, "源任务已改", "源描述已改")
            .unwrap();
        let changed = store
            .set_progress(&changed.id, changed.revision, 90)
            .unwrap();
        assert_eq!(
            (changed.title.as_str(), changed.progress),
            ("源任务已改", 90)
        );

        let copy = store
            .copy(&source.id, "today", "copy-a-today", Some(&frozen))
            .unwrap();
        assert_ne!(copy.id, source.id);
        assert_eq!(
            (
                copy.title.as_str(),
                copy.description.as_str(),
                copy.progress,
                copy.pool.as_str(),
                copy.revision
            ),
            ("原任务", "原描述", 40, "today", 1),
        );
        assert_eq!(
            history_of(&path, &copy.id),
            vec![(1, "created".into(), "原任务".into(), "原描述".into())]
        );
        assert_eq!(history_of(&path, &source.id).len(), 2);
        let (pool, revision, progress, title, description, created_at, _updated_at, key) =
            snapshot(&path, &copy.id);
        assert_eq!((pool.as_str(), revision, progress), ("today", 1, 40));
        assert_eq!(
            (title.as_str(), description.as_str(), key.as_str()),
            ("原任务", "原描述", "copy-a-today")
        );
        assert!(!created_at.is_empty());

        let copy = store
            .edit(&copy.id, copy.revision, "副本标题", "副本描述")
            .unwrap();
        let source_now = store
            .list()
            .unwrap()
            .into_iter()
            .find(|task| task.id == source.id)
            .unwrap();
        assert_eq!(
            (source_now.title.as_str(), source_now.progress),
            ("源任务已改", 90)
        );
        assert_eq!((copy.title.as_str(), copy.progress), ("副本标题", 40));

        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        let listed = reopened.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed
            .iter()
            .any(|task| task.id == source.id && task.title == "源任务已改" && task.progress == 90));
        assert!(listed.iter().any(|task| task.id == copy.id
            && task.title == "副本标题"
            && task.pool == "today"
            && task.progress == 40));
        println!("COPY_SNAPSHOT=40 SOURCE_AFTER=90 COPY_HISTORY_ROWS=1 SOURCE_HISTORY_ROWS=2 REOPEN=PASS");
    }

    #[test]
    fn copy_without_snapshot_uses_the_current_source_row() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store
            .create("source-intent", "当前标题", "当前描述")
            .unwrap();
        let source = store.set_progress(&source.id, source.revision, 55).unwrap();
        let copy = store
            .copy(&source.id, "must", "copy-current", None)
            .unwrap();
        assert_ne!(copy.id, source.id);
        assert_eq!(
            (
                copy.title.as_str(),
                copy.description.as_str(),
                copy.progress,
                copy.pool.as_str(),
                copy.revision
            ),
            ("当前标题", "当前描述", 55, "must", 1),
        );
        assert_eq!(store.list().unwrap().len(), 2);
        println!("COPY_CURRENT_ROW=55 POOL=must REVISION=1");
    }

    #[test]
    fn copy_keeps_100_percent_and_lands_in_the_target_pool() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store
            .create("source-intent", "已完成任务", "完成描述")
            .unwrap();
        let source = store
            .set_progress(&source.id, source.revision, 100)
            .unwrap();
        let in_today = store
            .copy(&source.id, "today", "copy-100-today", None)
            .unwrap();
        let in_must = store
            .copy(&source.id, "must", "copy-100-must", None)
            .unwrap();
        for copy in [&in_today, &in_must] {
            assert_ne!(copy.id, source.id);
            assert_eq!((copy.progress, copy.revision), (100, 1));
            assert_eq!(history_of(&path, &copy.id).len(), 1);
        }
        assert_eq!(
            (in_today.pool.as_str(), in_must.pool.as_str()),
            ("today", "must")
        );
        assert_eq!(snapshot(&path, &source.id).2, 100);
        assert_eq!(snapshot(&path, &source.id).0, "todo");
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        let listed = reopened.list().unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed
            .iter()
            .any(|task| task.id == in_today.id && task.pool == "today" && task.progress == 100));
        assert!(listed
            .iter()
            .any(|task| task.id == in_must.id && task.pool == "must" && task.progress == 100));
        assert!(listed
            .iter()
            .any(|task| task.id == source.id && task.pool == "todo" && task.progress == 100));
        println!("COPY_100=PASS POOLS=today,must REOPEN=PASS");
    }

    #[test]
    fn copy_same_key_is_idempotent_and_new_actions_create_new_copies() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store.create("source-intent", "复制源", "复制描述").unwrap();
        let source = store.set_progress(&source.id, source.revision, 30).unwrap();
        let frozen = CopySnapshot {
            title: "复制源".into(),
            description: "复制描述".into(),
            progress: 30.0,
        };

        let first = store
            .copy(&source.id, "today", "copy-token-today", Some(&frozen))
            .unwrap();
        let repeated = store
            .copy(&source.id, "today", "copy-token-today", Some(&frozen))
            .unwrap();
        assert_eq!(repeated, first);
        assert_eq!(store.list().unwrap().len(), 2);
        assert_eq!(history(&path).len(), 2);

        let same_key_other_snapshot = store
            .copy(
                &source.id,
                "today",
                "copy-token-today",
                Some(&CopySnapshot {
                    title: "别的标题".into(),
                    description: "别的描述".into(),
                    progress: 99.0,
                }),
            )
            .unwrap();
        assert_eq!(same_key_other_snapshot, first);
        assert_eq!(store.list().unwrap().len(), 2);

        let in_must = store
            .copy(&source.id, "must", "copy-token-must", Some(&frozen))
            .unwrap();
        assert_ne!(in_must.id, first.id);
        assert_eq!((in_must.pool.as_str(), in_must.progress), ("must", 30));
        let new_action = store
            .copy(&source.id, "today", "copy-token2-today", Some(&frozen))
            .unwrap();
        assert_ne!(new_action.id, first.id);
        assert_eq!(store.list().unwrap().len(), 4);
        assert_eq!(history(&path).len(), 4);
        println!("COPY_SAME_KEY=IDEMPOTENT SAME_KEY_ROWS=1 OTHER_POOL=NEW COPY NEW_ACTION=NEW COPY TOTAL=4");
    }

    #[test]
    fn invalid_copy_requests_are_rejected_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store.create("source-intent", "任务", "描述").unwrap();
        let source = store.set_progress(&source.id, source.revision, 20).unwrap();
        let before = snapshot(&path, &source.id);
        let history_before = history(&path).len();
        let valid = CopySnapshot {
            title: "快照标题".into(),
            description: "快照描述".into(),
            progress: 20.0,
        };

        for pool in ["someday", "TODO", " todo", "must ", "", "全部"] {
            assert_eq!(
                store
                    .copy(&source.id, pool, "copy-pool", Some(&valid))
                    .unwrap_err()
                    .code,
                "VALIDATION"
            );
        }
        assert_eq!(
            store
                .copy("", "today", "copy-id", Some(&valid))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .copy(&source.id, "today", "", Some(&valid))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .copy(&source.id, "today", &"a".repeat(129), Some(&valid))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .copy(&source.id, "today", "copy missing", Some(&valid))
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .copy("missing-id", "today", "copy-missing", Some(&valid))
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        for snapshot in [
            CopySnapshot {
                title: " \n\t".into(),
                description: "描述".into(),
                progress: 20.0,
            },
            CopySnapshot {
                title: "标题".into(),
                description: "bad\0text".into(),
                progress: 20.0,
            },
            CopySnapshot {
                title: "标题".into(),
                description: "描述".into(),
                progress: 20.5,
            },
            CopySnapshot {
                title: "标题".into(),
                description: "描述".into(),
                progress: 101.0,
            },
            CopySnapshot {
                title: "标题".into(),
                description: "描述".into(),
                progress: f64::NAN,
            },
        ] {
            assert_eq!(
                store
                    .copy(
                        &source.id,
                        "today",
                        "copy-invalid-snapshot",
                        Some(&snapshot)
                    )
                    .unwrap_err()
                    .code,
                "VALIDATION"
            );
        }

        assert_eq!(snapshot(&path, &source.id), before);
        assert_eq!(history(&path).len(), history_before);
        assert_eq!(store.list().unwrap(), vec![source]);
        println!("INVALID_COPY=REJECTED POOL_KEY_SNAPSHOT=VALIDATION MISSING=NOT_FOUND WRITES=0");
    }

    #[test]
    fn concurrent_copy_with_the_same_key_creates_one_copy() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store.create("source-intent", "并发复制", "描述").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                let source_id = source.id.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store
                        .copy(&source_id, "today", "copy-concurrent", None)
                        .unwrap()
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(results[0].id, results[1].id);
        assert_eq!(store.list().unwrap().len(), 2);
        assert_eq!(history(&directory.join("tasks.sqlite3")).len(), 2);
        println!("CONCURRENT_COPY=SAME_ID TOTAL=2");
    }

    #[test]
    fn failed_copy_rolls_back_and_writes_nothing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let source = store.create("source-intent", "任务", "描述").unwrap();
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_copy BEFORE INSERT ON tasks WHEN NEW.pool = 'must' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .copy(&source.id, "must", "copy-failed", None)
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(store.list().unwrap(), vec![source.clone()]);
        assert_eq!(history(&path).len(), 1);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_copy;")
            .unwrap();
        connection.close().unwrap();
        let copied = store.copy(&source.id, "must", "copy-failed", None).unwrap();
        assert_eq!((copied.pool.as_str(), copied.progress), ("must", 0));
        assert_eq!(store.list().unwrap().len(), 2);
        println!("FAILED_COPY=STORAGE PARTIAL_WRITE=NONE RETRY=PASS");
    }

    #[test]
    fn failed_progress_write_rolls_back_and_writes_nothing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-1", "任务", "描述").unwrap();
        let before = snapshot(&path, &created.id);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_progress BEFORE UPDATE ON tasks WHEN NEW.progress = 70 BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .set_progress(&created.id, created.revision, 70)
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(snapshot(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_progress;")
            .unwrap();
        connection.close().unwrap();
        let at_seventy = store
            .set_progress(&created.id, created.revision, 70)
            .unwrap();
        assert_eq!((at_seventy.progress, at_seventy.revision), (70, 2));
        println!("FAILED_PROGRESS=STORAGE PARTIAL_WRITE=NONE RETRY=PASS");
    }

    #[test]
    fn fresh_database_is_version_five_with_archive_conversion_and_app_meta() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(database_version(&path), SCHEMA_VERSION);
        assert_eq!(database_app_id(&path), APPLICATION_ID);
        assert!(has_archive_column(&path));
        assert!(columns(&path, "tasks")
            .iter()
            .any(|name| name == "converted_at"));
        assert!(table_exists(&path, "notes"));
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(count(&path, "app_meta"), 0);
        let connection =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let integrity: String = connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        let foreign_key_rows: i64 = connection
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        connection.close().unwrap();
        assert_eq!((integrity.as_str(), foreign_key_rows), ("ok", 0));
        assert!(store.list().unwrap().is_empty());
        assert!(store.list_archived().unwrap().is_empty());
        assert!(store.list_converted().unwrap().is_empty());
        println!("FRESH_SCHEMA_VERSION=10 ARCHIVED_AT=PRESENT CONVERTED_AT=PRESENT APP_META=PRESENT INTEGRITY=ok FOREIGN_KEYS=0");
    }

    #[test]
    fn archiving_hides_tasks_from_all_pools_and_keeps_pool_progress_and_history() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let todo = store.create("intent-todo", "归档待办", "待办描述").unwrap();
        let todo = store.set_progress(&todo.id, todo.revision, 40).unwrap();
        let today_seed = store
            .create("intent-today", "归档今日", "今日描述")
            .unwrap();
        let today = store
            .move_to(&today_seed.id, "today", today_seed.revision)
            .unwrap();
        let must_seed = store.create("intent-must", "归档必做", "必做描述").unwrap();
        let must = store
            .move_to(&must_seed.id, "must", must_seed.revision)
            .unwrap();
        let must = store.set_progress(&must.id, must.revision, 99).unwrap();
        let history_before = vec![
            history_of(&path, &todo.id),
            history_of(&path, &today.id),
            history_of(&path, &must.id),
        ];
        let before = [
            full_record(&path, &todo.id),
            full_record(&path, &today.id),
            full_record(&path, &must.id),
        ];

        thread::sleep(std::time::Duration::from_millis(15));
        let archived_todo = store.archive(&todo.id, todo.revision).unwrap();
        thread::sleep(std::time::Duration::from_millis(15));
        let archived_today = store.archive(&today.id, today.revision).unwrap();
        thread::sleep(std::time::Duration::from_millis(15));
        let archived_must = store.archive(&must.id, must.revision).unwrap();

        for (archived, original) in [
            (&archived_todo, &todo),
            (&archived_today, &today),
            (&archived_must, &must),
        ] {
            assert_eq!(archived.pool, original.pool);
            assert_eq!(archived.progress, original.progress);
            assert_eq!(archived.revision, original.revision + 1);
            assert!(archived.archived_at.is_some());
        }
        let after = [
            full_record(&path, &todo.id),
            full_record(&path, &today.id),
            full_record(&path, &must.id),
        ];
        for (before, after) in before.iter().zip(after.iter()) {
            assert_eq!(
                (
                    after.0.as_str(),
                    after.2,
                    after.3.as_str(),
                    after.4.as_str(),
                    after.6.as_str()
                ),
                (
                    before.0.as_str(),
                    before.2,
                    before.3.as_str(),
                    before.4.as_str(),
                    before.6.as_str()
                )
            );
            assert_eq!(after.1, before.1 + 1);
            assert!(after.5.is_some());
            assert_ne!(after.7, before.7);
        }
        assert_eq!(
            vec![
                history_of(&path, &todo.id),
                history_of(&path, &today.id),
                history_of(&path, &must.id)
            ],
            history_before
        );
        assert!(store.list().unwrap().is_empty());
        let archived = store.list_archived().unwrap();
        assert_eq!(
            archived,
            vec![
                archived_must.clone(),
                archived_today.clone(),
                archived_todo.clone()
            ]
        );
        assert_eq!(
            store.find_creation("intent-todo").unwrap(),
            Some(archived_todo)
        );
        println!("ARCHIVE_ALL_POOLS=3 ACTIVE=0 ARCHIVED=3 ORDER=must,today,todo POOL_PROGRESS_HISTORY=UNCHANGED");
    }

    #[test]
    fn completed_task_archives_and_restores_at_100_percent() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-100", "一百任务", "完成描述").unwrap();
        let completed = store
            .set_progress(&created.id, created.revision, 100)
            .unwrap();
        let archived = store.archive(&completed.id, completed.revision).unwrap();
        assert_eq!(
            (archived.progress, archived.pool.as_str(), archived.revision),
            (100, "todo", 3)
        );
        assert!(archived.archived_at.is_some());
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.list_archived().unwrap(), vec![archived.clone()]);
        drop(store);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(store.list_archived().unwrap(), vec![archived.clone()]);
        let restored = store.restore(&archived.id, archived.revision).unwrap();
        assert_eq!(
            (
                restored.progress,
                restored.pool.as_str(),
                restored.revision,
                restored.archived_at.as_deref()
            ),
            (100, "todo", 4, None)
        );
        assert_eq!(store.list().unwrap(), vec![restored.clone()]);
        assert!(store.list_archived().unwrap().is_empty());
        assert_eq!(
            history_of(&path, &created.id),
            vec![(1, "created".into(), "一百任务".into(), "完成描述".into())]
        );
        println!(
            "ARCHIVE_100=PASS RESTORE_POOL=todo PROGRESS=100 REVISION={} HISTORY_ROWS=1",
            restored.revision
        );
    }

    #[test]
    fn archived_task_progress_updates_without_restoring_or_refreshing_archive_time() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-progress", "归档进度", "描述").unwrap();
        let created = store
            .set_progress(&created.id, created.revision, 40)
            .unwrap();
        let archived = store.archive(&created.id, created.revision).unwrap();
        let marker = archived.archived_at.clone().unwrap();
        let history_before = history_of(&path, &created.id);

        let at_fifty = store
            .set_progress(&archived.id, archived.revision, 50)
            .unwrap();
        assert_eq!(
            (at_fifty.progress, at_fifty.archived_at.as_deref()),
            (50, Some(marker.as_str()))
        );
        let at_hundred = store
            .set_progress(&at_fifty.id, at_fifty.revision, 100)
            .unwrap();
        assert_eq!(
            (at_hundred.progress, at_hundred.archived_at.as_deref()),
            (100, Some(marker.as_str()))
        );
        let at_zero = store
            .set_progress(&at_hundred.id, at_hundred.revision, 0)
            .unwrap();
        assert_eq!(
            (at_zero.progress, at_zero.archived_at.as_deref()),
            (0, Some(marker.as_str()))
        );
        assert_eq!(at_zero.revision, 6);
        assert!(store.list().unwrap().is_empty());
        assert_eq!(store.list_archived().unwrap(), vec![at_zero.clone()]);
        assert_eq!(
            store.find_creation("intent-progress").unwrap(),
            Some(at_zero.clone())
        );
        assert_eq!(history_of(&path, &created.id), history_before);
        assert_eq!(
            full_record(&path, &created.id).5.as_deref(),
            Some(marker.as_str())
        );
        println!(
            "ARCHIVED_PROGRESS=0,50,100 ARCHIVE_TIME=STABLE ACTIVE_LIST=EMPTY HISTORY=UNCHANGED"
        );
    }

    #[test]
    fn restoring_keeps_the_latest_progress_from_while_archived() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-latest", "最新进度", "描述").unwrap();
        let created = store
            .set_progress(&created.id, created.revision, 40)
            .unwrap();
        let archived = store.archive(&created.id, created.revision).unwrap();
        let changed = store
            .set_progress(&archived.id, archived.revision, 70)
            .unwrap();
        let restored = store.restore(&changed.id, changed.revision).unwrap();
        assert_eq!(
            (
                restored.pool.as_str(),
                restored.progress,
                restored.archived_at.as_deref()
            ),
            ("todo", 70, None)
        );
        assert_eq!(store.list().unwrap(), vec![restored]);
        assert!(store.list_archived().unwrap().is_empty());
        println!("RESTORE_AFTER_ARCHIVED_PROGRESS=70 POOL=todo");
    }

    #[test]
    fn restoring_from_today_and_must_always_lands_in_todo() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let today_seed = store.create("intent-today", "今日恢复", "描述").unwrap();
        let today = store
            .move_to(&today_seed.id, "today", today_seed.revision)
            .unwrap();
        let must_seed = store.create("intent-must", "必做恢复", "描述").unwrap();
        let must = store
            .move_to(&must_seed.id, "must", must_seed.revision)
            .unwrap();
        let today = store.set_progress(&today.id, today.revision, 30).unwrap();
        let must = store.set_progress(&must.id, must.revision, 80).unwrap();
        let archived_today = store.archive(&today.id, today.revision).unwrap();
        let archived_must = store.archive(&must.id, must.revision).unwrap();
        let restored_today = store
            .restore(&archived_today.id, archived_today.revision)
            .unwrap();
        let restored_must = store
            .restore(&archived_must.id, archived_must.revision)
            .unwrap();
        assert_eq!(
            (restored_today.pool.as_str(), restored_today.progress),
            ("todo", 30)
        );
        assert_eq!(
            (restored_must.pool.as_str(), restored_must.progress),
            ("todo", 80)
        );
        assert!(store.list_archived().unwrap().is_empty());
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|task| task.pool == "todo"));
        assert!(listed
            .iter()
            .any(|task| task.id == restored_today.id && task.progress == 30));
        assert!(listed
            .iter()
            .any(|task| task.id == restored_must.id && task.progress == 80));
        println!("RESTORE_TODAY_AND_MUST=POOL_todo PROGRESS_KEPT=30,80");
    }

    #[test]
    fn repeated_archive_is_a_no_op_and_stale_archive_conflicts() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-repeat", "重复归档", "描述").unwrap();
        let created_before = full_record(&path, &created.id);
        assert_eq!(store.archive("", 1).unwrap_err().code, "VALIDATION");
        assert_eq!(
            store.archive(&created.id, 0).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store.archive("missing-id", 1).unwrap_err().code,
            "NOT_FOUND"
        );
        assert_eq!(full_record(&path, &created.id), created_before);
        let archived = store.archive(&created.id, created.revision).unwrap();
        let before = full_record(&path, &created.id);
        let repeated = store.archive(&archived.id, archived.revision).unwrap();
        assert_eq!(repeated, archived);
        assert_eq!(full_record(&path, &created.id), before);
        assert_eq!(
            store
                .archive(&archived.id, created.revision)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(full_record(&path, &created.id), before);
        assert_eq!(store.list_archived().unwrap(), vec![archived]);
        println!("REPEAT_ARCHIVE=NO_OP STALE_ARCHIVE=CONFLICT UNCHANGED=PASS");
    }

    #[test]
    fn restore_boundaries_are_validation_conflict_not_found_without_writes() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-restore", "恢复边界", "描述").unwrap();
        let active_before = full_record(&path, &created.id);
        assert_eq!(
            store
                .restore(&created.id, created.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(store.restore("", 1).unwrap_err().code, "VALIDATION");
        assert_eq!(
            store.restore(&created.id, 0).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store.restore("missing-id", 1).unwrap_err().code,
            "NOT_FOUND"
        );
        assert_eq!(full_record(&path, &created.id), active_before);

        let archived = store.archive(&created.id, created.revision).unwrap();
        let archived_before = full_record(&path, &created.id);
        assert_eq!(
            store
                .restore(&archived.id, created.revision)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert_eq!(full_record(&path, &created.id), archived_before);
        let restored = store.restore(&archived.id, archived.revision).unwrap();
        let restored_before = full_record(&path, &created.id);
        assert_eq!(
            store
                .restore(&archived.id, restored.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(full_record(&path, &created.id), restored_before);
        assert_eq!(history_of(&path, &created.id).len(), 1);
        assert_eq!(
            (restored.pool.as_str(), restored.archived_at.as_deref()),
            ("todo", None)
        );
        println!(
            "RESTORE_ACTIVE=VALIDATION STALE=CONFLICT MISSING=NOT_FOUND REPEAT=VALIDATION WRITES=0"
        );
    }

    #[test]
    fn concurrent_archive_and_progress_have_exactly_one_winner() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let task = store.create("intent-race", "并发归档", "描述").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                let id = task.id.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store.archive(&id, 1)
                })
            })
            .collect();
        let results: Vec<Result<Task, TaskError>> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        for result in &results {
            if let Err(error) = result {
                assert_eq!(error.code, "CONFLICT");
            }
        }
        let archived = store.list_archived().unwrap();
        assert_eq!(archived.len(), 1);
        assert_eq!(archived[0].revision, 2);
        assert!(store.list().unwrap().is_empty());

        let task = store.create("intent-race-2", "归档与进度", "描述").unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let archive_store = store.clone();
        let archive_id = task.id.clone();
        let archive_revision = task.revision;
        let archive_barrier = barrier.clone();
        let archive_handle = thread::spawn(move || {
            archive_barrier.wait();
            archive_store.archive(&archive_id, archive_revision)
        });
        let progress_store = store.clone();
        let progress_id = task.id.clone();
        let progress_revision = task.revision;
        let progress_barrier = barrier.clone();
        let progress_handle = thread::spawn(move || {
            progress_barrier.wait();
            progress_store.set_progress(&progress_id, progress_revision, 55)
        });
        let archive_result = archive_handle.join().unwrap();
        let progress_result = progress_handle.join().unwrap();
        assert_eq!(
            [&archive_result, &progress_result]
                .iter()
                .filter(|result| result.is_ok())
                .count(),
            1
        );
        for result in [&archive_result, &progress_result] {
            if let Err(error) = result {
                assert_eq!(error.code, "CONFLICT");
            }
        }
        let record = full_record(&directory.join("tasks.sqlite3"), &task.id);
        if record.5.is_some() {
            assert_eq!(record.2, 0);
            assert!(store.list().unwrap().is_empty());
        } else {
            assert_eq!(record.2, 55);
            assert_eq!(store.list().unwrap().len(), 1);
        }
        println!("CONCURRENT_ARCHIVE=ONE_WINNER ARCHIVE_VS_PROGRESS=ONE_WINNER CONSISTENT=PASS");
    }

    #[test]
    fn archive_and_restore_survive_reopen() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-reopen", "重启归档", "描述").unwrap();
        let created = store
            .set_progress(&created.id, created.revision, 60)
            .unwrap();
        let archived = store.archive(&created.id, created.revision).unwrap();
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list_archived().unwrap(), vec![archived.clone()]);
        assert!(reopened.list().unwrap().is_empty());
        let restored = reopened.restore(&archived.id, archived.revision).unwrap();
        drop(reopened);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap(), vec![restored.clone()]);
        assert!(reopened.list_archived().unwrap().is_empty());
        assert_eq!(
            (
                restored.pool.as_str(),
                restored.progress,
                restored.archived_at.as_deref()
            ),
            ("todo", 60, None)
        );
        println!("ARCHIVE_REOPEN=PASS RESTORE_REOPEN=PASS PROGRESS=60");
    }

    #[test]
    fn version_one_database_upgrades_without_changing_rows_or_history() {
        let directory = isolated_dir();
        let path = v1_database(&directory);
        assert_eq!(database_version(&path), 1);
        let records = v1_records(&path);
        let histories = v1_history(&path);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(database_version(&path), SCHEMA_VERSION);
        assert_eq!(database_app_id(&path), APPLICATION_ID);
        assert!(has_archive_column(&path));
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(v1_records(&path), records);
        assert_eq!(v1_history(&path), histories);
        for id in ["v1-todo", "v1-today", "v1-must"] {
            assert!(full_record(&path, id).5.is_none());
        }
        let listed = store.list().unwrap();
        let summary: Vec<(&str, i64)> = listed
            .iter()
            .map(|task| (task.pool.as_str(), task.progress))
            .collect();
        assert_eq!(summary, vec![("must", 100), ("today", 40), ("todo", 0)]);
        assert!(store.list_archived().unwrap().is_empty());
        let today = listed
            .iter()
            .find(|task| task.id == "v1-today")
            .unwrap()
            .clone();
        let archived = store.archive(&today.id, today.revision).unwrap();
        assert!(archived.archived_at.is_some());
        assert_eq!(store.list_archived().unwrap(), vec![archived]);
        assert_eq!(store.list().unwrap().len(), 2);
        println!("V1_TO_V10=PASS VERSION=10 APP_ID=UNCHANGED ROWS=3 HISTORY=UNCHANGED APP_META=PRESENT ARCHIVE_AFTER_UPGRADE=PASS");
    }

    #[test]
    fn version_two_database_upgrades_to_current_version_in_place() {
        let directory = isolated_dir();
        let path = v1_database(&directory);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATION_002).unwrap();
        connection.close().unwrap();
        assert_eq!(database_version(&path), 2);
        assert!(has_archive_column(&path));
        assert!(!columns(&path, "tasks")
            .iter()
            .any(|name| name == "converted_at"));
        let records = v1_records(&path);
        let histories = v1_history(&path);

        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(database_version(&path), SCHEMA_VERSION);
        assert!(columns(&path, "tasks")
            .iter()
            .any(|name| name == "converted_at"));
        assert!(table_exists(&path, "notes"));
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(v1_records(&path), records);
        assert_eq!(v1_history(&path), histories);
        assert_eq!(store.list().unwrap().len(), 3);
        assert!(store.list_archived().unwrap().is_empty());
        assert!(store.list_converted().unwrap().is_empty());
        println!(
            "V2_TO_V10=PASS VERSION=10 ROWS=3 NOTES=PRESENT APP_META=PRESENT HISTORY=UNCHANGED"
        );
    }

    #[test]
    fn failed_migration_step_rolls_back_to_version_one() {
        let directory = isolated_dir();
        let path = v1_database(&directory);
        let before = fs::read(&path).unwrap();
        let records = v1_records(&path);
        let histories = v1_history(&path);
        let mut connection = Connection::open(&path).unwrap();
        let error = TaskStore::apply_migrations(
            &mut connection,
            &[(
                2,
                "ALTER TABLE tasks ADD COLUMN archived_at TEXT; CREATE TABLE broken (;",
            )],
            2,
        )
        .unwrap_err();
        connection.close().unwrap();
        assert_eq!(error.code, "STORAGE");
        assert_eq!(database_version(&path), 1);
        assert!(!has_archive_column(&path));
        assert_eq!(v1_records(&path), records);
        assert_eq!(v1_history(&path), histories);
        assert_eq!(fs::read(&path).unwrap(), before);
        println!("MIGRATION_FAILURE=ROLLED_BACK VERSION=1 NO_ARCHIVE_COLUMN DATA=UNCHANGED");
    }

    #[test]
    fn migration_blocked_by_write_lock_stays_at_version_one() {
        let directory = isolated_dir();
        let path = v1_database(&directory);
        let before = fs::read(&path).unwrap();
        let records = v1_records(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE;").unwrap();
        let error = TaskStore::open_at(&directory).unwrap_err();
        blocker.execute_batch("ROLLBACK;").unwrap();
        blocker.close().unwrap();
        assert_eq!(error.code, "STORAGE");
        assert_eq!(database_version(&path), 1);
        assert!(!has_archive_column(&path));
        assert_eq!(v1_records(&path), records);
        assert_eq!(fs::read(&path).unwrap(), before);
        println!("MIGRATION_LOCK=STORAGE VERSION=1 NO_ARCHIVE_COLUMN DATA=UNCHANGED");
    }

    #[test]
    fn unsupported_versions_and_foreign_identity_are_rejected_without_writing() {
        fn rejected_without_writing(directory: &Path) {
            let path = directory.join("tasks.sqlite3");
            let before = fs::read(&path).unwrap();
            let error = TaskStore::open_at(directory).unwrap_err();
            assert_eq!(error.code, "STORAGE");
            assert_eq!(fs::read(&path).unwrap(), before);
        }

        let future = isolated_dir();
        let future_path = future.join("tasks.sqlite3");
        let connection = Connection::open(&future_path).unwrap();
        connection
            .execute_batch(&format!(
                "{MIGRATION_001}\nPRAGMA user_version = {};",
                SCHEMA_VERSION + 1
            ))
            .unwrap();
        connection.close().unwrap();
        rejected_without_writing(&future);
        assert!(!has_archive_column(&future_path));

        let zero = isolated_dir();
        let zero_path = zero.join("tasks.sqlite3");
        let connection = Connection::open(&zero_path).unwrap();
        connection
            .execute_batch(&format!(
                "PRAGMA application_id = {APPLICATION_ID}; CREATE TABLE untouched (value TEXT);"
            ))
            .unwrap();
        connection.close().unwrap();
        rejected_without_writing(&zero);

        let foreign = isolated_dir();
        let foreign_path = foreign.join("tasks.sqlite3");
        let connection = Connection::open(&foreign_path).unwrap();
        connection
            .execute_batch(&format!("{MIGRATION_001}\nPRAGMA application_id = 123;"))
            .unwrap();
        connection.close().unwrap();
        rejected_without_writing(&foreign);
        println!(
            "USER_VERSION_10=STORAGE USER_VERSION_0=STORAGE FOREIGN_APP_ID=STORAGE BYTES=UNCHANGED"
        );
    }

    #[test]
    fn second_open_of_an_upgraded_database_does_not_write_again() {
        let directory = isolated_dir();
        let path = v1_database(&directory);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(store.list().unwrap().len(), 3);
        drop(store);
        let bytes = fs::read(&path).unwrap();
        let records = v1_records(&path);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap().len(), 3);
        drop(reopened);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(v1_records(&path), records);
        println!("SECOND_OPEN=NO_MIGRATION_FILE_BYTES=UNCHANGED");
    }

    #[test]
    fn archived_tasks_reject_content_edits_and_pool_moves_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-guard", "归档护栏", "描述").unwrap();
        let archived = store.archive(&created.id, created.revision).unwrap();
        let before = full_record(&path, &created.id);
        assert_eq!(
            store
                .edit(&archived.id, archived.revision, "新标题", "新描述")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .move_to(&archived.id, "today", archived.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(full_record(&path, &created.id), before);
        assert_eq!(history_of(&path, &created.id).len(), 1);
        assert_eq!(store.list_archived().unwrap(), vec![archived.clone()]);
        let restored = store.restore(&archived.id, archived.revision).unwrap();
        let edited = store
            .edit(&restored.id, restored.revision, "恢复后标题", "恢复后描述")
            .unwrap();
        assert_eq!(
            (edited.pool.as_str(), edited.archived_at.as_deref()),
            ("todo", None)
        );
        assert_eq!(history_of(&path, &created.id).len(), 2);
        println!(
            "ARCHIVED_EDIT=VALIDATION ARCHIVED_MOVE=VALIDATION WRITES=0 RESTORE_THEN_EDIT=PASS"
        );
    }

    #[test]
    fn failed_archive_write_rolls_back_and_can_be_retried() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("intent-failed", "失败归档", "描述").unwrap();
        let before = full_record(&path, &created.id);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_archive BEFORE UPDATE ON tasks WHEN NEW.archived_at IS NOT NULL BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .archive(&created.id, created.revision)
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(full_record(&path, &created.id), before);
        assert_eq!(store.list().unwrap(), vec![created.clone()]);
        assert!(store.list_archived().unwrap().is_empty());
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_archive;")
            .unwrap();
        connection.close().unwrap();
        let archived = store.archive(&created.id, created.revision).unwrap();
        assert!(archived.archived_at.is_some());
        assert_eq!(archived.revision, 2);
        println!("FAILED_ARCHIVE=STORAGE PARTIAL_WRITE=NONE RETRY=PASS");
    }

    #[test]
    fn notes_are_created_listed_and_validated() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let first = store.create_note("第一个灵感", "正文一").unwrap();
        let second = store.create_note("第二个灵感", "第一行\n第二行").unwrap();
        let third = store.create_note("只有标题", "").unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(
            (first.title.as_str(), first.body.as_str()),
            ("第一个灵感", "正文一")
        );
        assert_eq!(
            (second.title.as_str(), second.body.as_str()),
            ("第二个灵感", "第一行\n第二行")
        );
        assert_eq!(third.body, "");
        assert_eq!(third.created_at, third.updated_at);
        assert!(!third.created_at.is_empty());
        assert_eq!(
            store.list_notes().unwrap(),
            vec![third.clone(), second.clone(), first.clone()]
        );
        for (title, body) in [
            ("", "正文"),
            (" \n\t", "正文"),
            ("标题", "bad\0body"),
            ("bad\0title", "正文"),
        ] {
            assert_eq!(
                store.create_note(title, body).unwrap_err().code,
                "VALIDATION"
            );
        }
        assert_eq!(store.list_notes().unwrap().len(), 3);
        assert_eq!(notes_rows(&path).len(), 3);
        assert_eq!(count(&path, "notes"), 3);
        let connection = Connection::open(&path).unwrap();
        let integrity: String = connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        let violations: i64 = connection
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        connection.close().unwrap();
        assert_eq!((integrity.as_str(), violations), ("ok", 0));
        println!(
            "NOTES_CREATED=3 LIST_ORDER=NEWEST_FIRST INVALID=VALIDATION NOTES_ROWS=3 INTEGRITY=OK"
        );
    }

    #[test]
    fn converting_a_note_creates_a_new_todo_task_and_removes_the_note() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note = store.create_note("写周报", "初稿\n细节").unwrap();
        let task = store
            .convert_note_to_task(&note.id, "note-conversion-1")
            .unwrap();
        assert_ne!(task.id, note.id);
        assert_eq!(
            (
                task.progress,
                task.pool.as_str(),
                task.revision,
                task.converted_at.as_deref()
            ),
            (0, "todo", 1, None)
        );
        assert_eq!(
            (task.title.as_str(), task.description.as_str()),
            ("写周报", "初稿\n细节")
        );
        assert_eq!(store.list().unwrap(), vec![task.clone()]);
        assert!(store.list_notes().unwrap().is_empty());
        assert!(store.list_converted().unwrap().is_empty());
        assert_eq!(count(&path, "notes"), 0);
        assert_eq!(count(&path, "tasks"), 1);
        assert_eq!(
            history_of(&path, &task.id),
            vec![(1, "created".into(), "写周报".into(), "初稿\n细节".into())]
        );
        assert_eq!(count(&path, "task_history"), 1);
        let (pool, revision, progress, title, description, _updated_at) = record(&path, &task.id);
        assert_eq!(
            (
                pool.as_str(),
                revision,
                progress,
                title.as_str(),
                description.as_str()
            ),
            ("todo", 1, 0, "写周报", "初稿\n细节")
        );
        assert_eq!(converted_at_of(&path, &task.id), None);
        println!("D2_NEW_ID=PASS POOL=todo PROGRESS=0 REVISION=1 NOTE_REMOVED=PASS");
    }

    #[test]
    fn repeated_note_conversion_is_idempotent_and_reused_keys_conflict() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note = store.create_note("幂等便签", "只转一次").unwrap();
        let task = store
            .convert_note_to_task(&note.id, "convert-once")
            .unwrap();
        let repeated = store
            .convert_note_to_task(&note.id, "convert-once")
            .unwrap();
        assert_eq!(repeated, task);
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(count(&path, "tasks"), 1);
        assert_eq!(count(&path, "notes"), 0);
        assert_eq!(count(&path, "task_history"), 1);

        let other_note = store.create_note("另一个便签", "另一个正文").unwrap();
        store.create("taken-key", "手工任务", "手工描述").unwrap();
        assert_eq!(
            store
                .convert_note_to_task(&other_note.id, "taken-key")
                .unwrap_err()
                .code,
            "TOKEN_CONFLICT"
        );
        assert_eq!(store.list_notes().unwrap().len(), 1);
        assert_eq!(count(&path, "tasks"), 2);

        assert_eq!(
            store
                .convert_note_to_task(&note.id, "convert-again")
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(count(&path, "tasks"), 2);
        println!("D2_IDEMPOTENT=PASS TOKEN_CONFLICT=PASS MISSING_NOTE=NOT_FOUND");
    }

    #[test]
    fn failed_note_delete_rolls_back_the_conversion() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note = store.create_note("回滚便签", "正文").unwrap();
        let before = notes_rows(&path);
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_note_delete BEFORE DELETE ON notes BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .convert_note_to_task(&note.id, "rollback-key")
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(notes_rows(&path), before);
        assert_eq!(count(&path, "tasks"), 0);
        assert_eq!(count(&path, "task_history"), 0);
        assert!(store.list().unwrap().is_empty());
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER reject_note_delete;")
            .unwrap();
        connection.close().unwrap();
        let task = store
            .convert_note_to_task(&note.id, "rollback-key")
            .unwrap();
        assert_eq!((task.progress, task.pool.as_str()), (0, "todo"));
        assert_eq!(count(&path, "notes"), 0);
        println!("FAILED_NOTE_DELETE=STORAGE ROLLBACK=PASS RETRY=PASS");
    }

    #[test]
    fn failed_history_write_rolls_back_the_note_conversion() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note = store.create_note("历史回滚便签", "正文").unwrap();
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("CREATE TRIGGER reject_create BEFORE INSERT ON task_history WHEN NEW.kind = 'created' BEGIN SELECT RAISE(ABORT, 'test failure'); END;").unwrap();
        connection.close().unwrap();
        assert_eq!(
            store
                .convert_note_to_task(&note.id, "history-rollback")
                .unwrap_err()
                .code,
            "STORAGE"
        );
        assert_eq!(count(&path, "notes"), 1);
        assert_eq!(count(&path, "tasks"), 0);
        assert_eq!(count(&path, "task_history"), 0);
        assert_eq!(store.list_notes().unwrap().len(), 1);
        println!("FAILED_HISTORY_WRITE=STORAGE NOTE_KEPT=PASS NO_TASK=PASS");
    }

    #[test]
    fn converting_a_task_keeps_progress_and_history_in_a_read_only_record() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("task-intent", "今日任务", "任务描述").unwrap();
        let moved = store
            .move_to(&created.id, "today", created.revision)
            .unwrap();
        let edited = store
            .edit(&moved.id, moved.revision, "今日任务（已编辑）", "新描述")
            .unwrap();
        let progressed = store.set_progress(&edited.id, edited.revision, 40).unwrap();
        assert_eq!(
            (
                progressed.pool.as_str(),
                progressed.revision,
                progressed.progress
            ),
            ("today", 4, 40)
        );
        let history_before = history_of(&path, &created.id);
        assert_eq!(history_before.len(), 2);

        let note = store
            .convert_task_to_note(&created.id, "task-conversion-1")
            .unwrap();
        assert_eq!(
            (note.title.as_str(), note.body.as_str()),
            ("今日任务（已编辑）", "新描述")
        );
        assert!(!note.created_at.is_empty());
        assert!(store.list().unwrap().is_empty());
        let converted_list = store.list_converted().unwrap();
        assert_eq!(converted_list.len(), 1);
        let converted = &converted_list[0];
        assert_eq!(
            (
                converted.id.as_str(),
                converted.progress,
                converted.pool.as_str(),
                converted.revision,
                converted.title.as_str()
            ),
            (created.id.as_str(), 40, "today", 5, "今日任务（已编辑）"),
        );
        assert!(converted.converted_at.is_some());
        assert_eq!(history_of(&path, &created.id), history_before);
        assert_eq!(count(&path, "task_history"), 2);
        assert_eq!(store.list_notes().unwrap(), vec![note.clone()]);
        let (pool, revision, progress, title, description, _updated_at) =
            record(&path, &created.id);
        assert_eq!(
            (
                pool.as_str(),
                revision,
                progress,
                title.as_str(),
                description.as_str()
            ),
            ("today", 5, 40, "今日任务（已编辑）", "新描述")
        );
        assert!(converted_at_of(&path, &created.id).is_some());
        println!(
            "D7_PROGRESS=40 POOL=today REVISION=5 HISTORY_ROWS=2 LIST_CONVERTED=1 LIST_NOTES=1"
        );
    }

    #[test]
    fn read_only_records_reject_writes_and_stay_unchanged() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store.create("readonly-intent", "只读记录", "描述").unwrap();
        let created = store
            .set_progress(&created.id, created.revision, 60)
            .unwrap();
        let note = store
            .convert_task_to_note(&created.id, "readonly-key")
            .unwrap();
        assert_eq!(store.list_notes().unwrap(), vec![note]);
        let converted_list = store.list_converted().unwrap();
        assert_eq!(converted_list.len(), 1);
        let converted = &converted_list[0];
        let before = snapshot(&path, &created.id);
        let history_before = history_of(&path, &created.id);

        assert_eq!(
            store
                .set_progress(&created.id, converted.revision, 10)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store.set_progress(&created.id, 1, 10).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .edit(&created.id, converted.revision, "改标题", "改描述")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .move_to(&created.id, "must", converted.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .copy(&created.id, "todo", "copy-converted", None)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(snapshot(&path, &created.id), before);
        assert_eq!(history_of(&path, &created.id), history_before);
        assert_eq!(store.list_converted().unwrap().len(), 1);

        // The triggers refuse even a connection that bypasses TaskStore.
        let connection = Connection::open(&path).unwrap();
        assert!(connection
            .execute(
                "UPDATE tasks SET progress = 10 WHERE id = ?1",
                [&created.id]
            )
            .is_err());
        assert!(connection
            .execute("DELETE FROM tasks WHERE id = ?1", [&created.id])
            .is_err());
        connection.close().unwrap();
        assert_eq!(snapshot(&path, &created.id), before);
        assert!(converted_at_of(&path, &created.id).is_some());
        println!("READ_ONLY=VALIDATION TRIGGER_FALLBACK=ABORT UNCHANGED=PASS");
    }

    #[test]
    fn conversion_records_reject_archive_and_keep_the_row() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let created = store
            .create("converted-archive", "转换后归档", "描述")
            .unwrap();
        let note = store
            .convert_task_to_note(&created.id, "converted-archive-key")
            .unwrap();
        assert_eq!(store.list_notes().unwrap(), vec![note]);
        let converted = store.list_converted().unwrap().into_iter().next().unwrap();
        let before = snapshot(&path, &converted.id);
        assert_eq!(
            store
                .archive(&converted.id, converted.revision)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(snapshot(&path, &converted.id), before);
        assert!(store.list_archived().unwrap().is_empty());
        println!("CONVERTED_ARCHIVE=VALIDATION ROW_UNCHANGED=1");
    }

    #[test]
    fn repeated_task_conversion_is_idempotent_and_conflicts_across_tasks() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let first = store
            .create("first-intent", "第一个任务", "第一个描述")
            .unwrap();
        let note = store.convert_task_to_note(&first.id, "shared-key").unwrap();
        let repeated = store.convert_task_to_note(&first.id, "shared-key").unwrap();
        assert_eq!(repeated, note);
        assert_eq!(count(&path, "notes"), 1);
        assert_eq!(
            store
                .find_creation("first-intent")
                .unwrap()
                .map(|task| task.converted_at.is_some()),
            Some(true)
        );

        let before = snapshot(&path, &first.id);
        assert_eq!(
            store
                .convert_task_to_note(&first.id, "fresh-key")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(snapshot(&path, &first.id), before);
        assert_eq!(count(&path, "notes"), 1);

        let second = store
            .create("second-intent", "第二个任务", "第二个描述")
            .unwrap();
        assert_eq!(
            store
                .convert_task_to_note(&second.id, "shared-key")
                .unwrap_err()
                .code,
            "TOKEN_CONFLICT"
        );
        assert_eq!(count(&path, "notes"), 1);
        assert_eq!(store.list().unwrap(), vec![second.clone()]);
        assert_eq!(
            store
                .convert_task_to_note("missing-task", "missing-key")
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        println!("D7_IDEMPOTENT=PASS CONVERTED_AGAIN=VALIDATION KEY_REUSE=TOKEN_CONFLICT");
    }

    #[test]
    fn active_notes_and_converted_lists_do_not_leak_into_each_other() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note_a = store.create_note("灵感A", "正文A").unwrap();
        let note_b = store.create_note("灵感B", "正文B").unwrap();
        let from_a = store.convert_note_to_task(&note_a.id, "d2-a").unwrap();
        let from_b = store.convert_note_to_task(&note_b.id, "d2-b").unwrap();
        let active = store
            .create("active-intent", "活动任务", "活动描述")
            .unwrap();
        let converted_note = store.convert_task_to_note(&active.id, "d7-active").unwrap();

        assert_eq!(store.list().unwrap(), vec![from_b.clone(), from_a.clone()]);
        let converted_list = store.list_converted().unwrap();
        assert_eq!(converted_list.len(), 1);
        assert_eq!(
            (
                converted_list[0].id.as_str(),
                converted_list[0].pool.as_str()
            ),
            (active.id.as_str(), "todo")
        );
        assert_eq!(store.list_notes().unwrap(), vec![converted_note]);
        assert_eq!(count(&path, "notes"), 1);
        assert_eq!(count(&path, "tasks"), 3);
        assert_eq!(count(&path, "task_history"), 3);
        println!("ACTIVE=2 CONVERTED=1 NOTES=1 FILTER=PASS");
    }

    #[test]
    fn notes_tasks_and_converted_records_survive_restart() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let (note_kept, task_from_note, note_from_task) = {
            let store = TaskStore::open_at(&directory).unwrap();
            let note_kept = store.create_note("留着的灵感", "正文").unwrap();
            let converted_note = store.create_note("要转换的灵感", "正文二").unwrap();
            let task_from_note = store
                .convert_note_to_task(&converted_note.id, "restart-d2")
                .unwrap();
            let active = store
                .create("restart-intent", "重启任务", "重启描述")
                .unwrap();
            let active = store.set_progress(&active.id, active.revision, 70).unwrap();
            let note_from_task = store
                .convert_task_to_note(&active.id, "restart-d7")
                .unwrap();
            (note_kept, task_from_note, note_from_task)
        };

        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(
            reopened.list_notes().unwrap(),
            vec![note_from_task.clone(), note_kept.clone()]
        );
        assert_eq!(reopened.list().unwrap(), vec![task_from_note.clone()]);
        let converted = reopened.list_converted().unwrap();
        assert_eq!(converted.len(), 1);
        assert_eq!(
            (
                converted[0].progress,
                converted[0].revision,
                converted[0].title.as_str()
            ),
            (70, 3, "重启任务")
        );
        assert_eq!(
            reopened.find_creation("restart-d2").unwrap(),
            Some(task_from_note.clone())
        );
        assert_eq!(count(&path, "notes"), 2);
        assert_eq!(count(&path, "tasks"), 2);
        assert_eq!(count(&path, "task_history"), 2);

        drop(reopened);
        let again = TaskStore::open_at(&directory).unwrap();
        assert_eq!(again.list_notes().unwrap().len(), 2);
        assert_eq!(again.list_converted().unwrap(), converted);
        assert_eq!(again.list().unwrap(), vec![task_from_note]);
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        println!("RESTART_NOTES=2 CONVERTED=1 ACTIVE=1 VERSION=9 REOPEN=PASS");
    }

    #[test]
    fn existing_v1_database_is_upgraded_in_place() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATION_001).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES ('task-1', 'legacy-1', '旧任务', '旧描述', 100, 'must', 3)",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('task-1', 1, 'created', '旧任务', '旧描述')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('task-1', 3, 'edited', '旧任务', '旧描述')",
            [],
        ).unwrap();
        connection.close().unwrap();
        assert_eq!(columns(&path, "tasks").len(), 9);
        let before_row = snapshot(&path, "task-1");
        let before_history = history_of(&path, "task-1");

        let store = TaskStore::open_at(&directory).unwrap();
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (
                listed[0].id.as_str(),
                listed[0].progress,
                listed[0].pool.as_str(),
                listed[0].revision,
                listed[0].converted_at.clone()
            ),
            ("task-1", 100, "must", 3, None),
        );
        assert!(store.list_converted().unwrap().is_empty());
        assert!(store.list_notes().unwrap().is_empty());
        drop(store);

        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert_eq!(application_id(&path), 1_413_697_108);
        assert_eq!(columns(&path, "tasks").len(), 11);
        assert!(columns(&path, "tasks")
            .iter()
            .any(|name| name == "converted_at"));
        assert!(table_exists(&path, "notes"));
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(count(&path, "notes"), 0);
        assert_eq!(snapshot(&path, "task-1"), before_row);
        assert_eq!(history_of(&path, "task-1"), before_history);
        println!("V1_TO_V10=PASS APPLICATION_ID=UNCHANGED COLUMNS=11 NOTES_TABLE=OK APP_META=OK ROWS_UNCHANGED=PASS");
    }

    #[test]
    fn failed_migration_rolls_back_to_the_v1_database() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATION_001).unwrap();
        // A trigger whose name 003 needs makes the last statement of 003 fail
        // after the table and the column were already written inside the upgrade
        // transaction, so the rollback has something real to undo.
        connection.execute_batch(
            "CREATE TABLE collision (id TEXT); \
             CREATE TRIGGER tasks_converted_readonly BEFORE UPDATE ON collision BEGIN SELECT RAISE(ABORT, 'collision'); END;"
        ).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES ('task-1', 'legacy-1', '旧任务', '旧描述', 50, 'today', 2)",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('task-1', 1, 'created', '旧任务', '旧描述')",
            [],
        ).unwrap();
        connection.close().unwrap();
        let before_row = snapshot(&path, "task-1");
        let before_history = history_of(&path, "task-1");
        assert_eq!(columns(&path, "tasks").len(), 9);

        assert_eq!(TaskStore::open_at(&directory).unwrap_err().code, "STORAGE");
        assert_eq!(user_version(&path), 1);
        assert_eq!(columns(&path, "tasks").len(), 9);
        assert!(!columns(&path, "tasks")
            .iter()
            .any(|name| name == "converted_at"));
        assert!(!table_exists(&path, "notes"));
        assert_eq!(snapshot(&path, "task-1"), before_row);
        assert_eq!(history_of(&path, "task-1"), before_history);

        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TRIGGER tasks_converted_readonly; DROP TABLE collision;")
            .unwrap();
        connection.close().unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(store.list().unwrap().len(), 1);
        assert_eq!(store.list().unwrap()[0].progress, 50);
        println!("MIGRATION_FAILURE=STORAGE ROLLBACK_TO_V1=PASS RETRY_V1_TO_V10=PASS");
    }

    #[test]
    fn note_task_note_round_trip_keeps_the_text() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let note = store.create_note("原始想法", "第一行\n第二行").unwrap();
        let task = store
            .convert_note_to_task(&note.id, "roundtrip-d2")
            .unwrap();
        let back = store
            .convert_task_to_note(&task.id, "roundtrip-d7")
            .unwrap();
        assert_eq!(
            (back.title.as_str(), back.body.as_str()),
            (note.title.as_str(), note.body.as_str())
        );
        assert_ne!(back.id, note.id);
        assert_eq!(store.list_notes().unwrap(), vec![back.clone()]);
        assert!(store.list().unwrap().is_empty());
        let converted = store.list_converted().unwrap();
        assert_eq!(converted.len(), 1);
        assert_eq!(
            (
                converted[0].id.as_str(),
                converted[0].progress,
                converted[0].revision
            ),
            (task.id.as_str(), 0, 2)
        );
        assert_eq!(history_of(&path, &task.id).len(), 1);
        println!("ROUND_TRIP_TEXT=PASS CONVERTED_PROGRESS=0 REVISION=2");
    }

    #[test]
    fn first_settlement_records_a_baseline_date_without_moving_any_task() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let task = today_task(&store, "baseline-intent", "基线任务", 40);
        let before = record(&path, &task.id);
        let history_before = history_of(&path, &task.id);

        let settlement = store.settle("2026-01-01").unwrap();
        assert_eq!(
            (
                settlement.outcome.as_str(),
                settlement.moved,
                settlement.kept,
                settlement.missed_days
            ),
            ("baseline", 0, 0, 0),
        );
        assert_eq!(settlement.previous_date, None);
        assert_eq!(record(&path, &task.id), before);
        assert_eq!(history_of(&path, &task.id), history_before);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-01-01")
        );

        let repeated = store.settle("2026-01-01").unwrap();
        assert_eq!((repeated.outcome.as_str(), repeated.moved), ("skipped", 0));
        assert_eq!(record(&path, &task.id), before);
        println!("BASELINE=NO_MOVE MOVED=0 DATE=2026-01-01 REPEAT=SKIPPED UNCHANGED=PASS");
    }

    #[test]
    fn settlement_keeps_untimed_today_tasks_and_completed_ones() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-03-01");
        let zero = today_task(&store, "settle-zero", "零进度", 0);
        let forty = today_task(&store, "settle-forty", "四十进度", 40);
        let nearly = today_task(&store, "settle-ninety-nine", "九十九进度", 99);
        let done = today_task(&store, "settle-hundred", "已完成", 100);
        let todo_seed = store.create("settle-todo", "待办任务", "待办描述").unwrap();
        let todo = store
            .set_progress(&todo_seed.id, todo_seed.revision, 20)
            .unwrap();
        let must_seed = store.create("settle-must", "必做任务", "必做描述").unwrap();
        let must = store
            .move_to(&must_seed.id, "must", must_seed.revision)
            .unwrap();
        let must = store.set_progress(&must.id, must.revision, 50).unwrap();
        let done_before = record(&path, &done.id);
        let todo_before = full_record(&path, &todo.id);
        let must_before = full_record(&path, &must.id);
        let history_before = count(&path, "task_history");

        let settlement = store.settle("2026-03-02").unwrap();
        assert_eq!(
            (
                settlement.outcome.as_str(),
                settlement.moved,
                settlement.kept,
                settlement.missed_days
            ),
            ("settled", 0, 1, 0),
        );
        for (task, progress) in [(&zero, 0), (&forty, 40), (&nearly, 99)] {
            let (pool, revision, saved_progress, title, description, _updated_at) =
                record(&path, &task.id);
            assert_eq!((pool.as_str(), saved_progress), ("today", progress));
            assert_eq!(revision, task.revision);
            assert_eq!(
                (title.as_str(), description.as_str()),
                (task.title.as_str(), task.description.as_str())
            );
        }
        assert_eq!(record(&path, &done.id), done_before);
        assert_eq!(full_record(&path, &todo.id), todo_before);
        assert_eq!(full_record(&path, &must.id), must_before);
        assert_eq!(count(&path, "tasks"), 6);
        assert_eq!(count(&path, "task_history"), history_before);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-03-02")
        );
        println!("UNTIMED=0,40,99->today 100->today MOVED=0 KEPT=1 HISTORY_UNCHANGED=PASS");
    }

    #[test]
    fn completed_tasks_stay_in_today_pool_across_consecutive_boundaries() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-04-01");
        let done = today_task(&store, "stay-hundred", "留池完成任务", 100);
        let before = full_record(&path, &done.id);
        let history_before = history_of(&path, &done.id);

        for date in ["2026-04-02", "2026-04-03", "2026-04-04"] {
            let settlement = store.settle(date).unwrap();
            assert_eq!((settlement.moved, settlement.kept), (0, 1));
            assert_eq!(full_record(&path, &done.id), before);
        }
        assert_eq!(history_of(&path, &done.id), history_before);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-04-04")
        );
        println!("COMPLETED_TASK=STAYS_IN_TODAY REVISION_UNCHANGED=3 DAYS=3 KEPT=1");
    }

    #[test]
    fn repeated_settlement_on_the_same_day_is_a_no_op() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-05-01");
        let first = today_task(&store, "same-day-first", "先结算", 40);
        assert_eq!(store.settle("2026-05-02").unwrap().moved, 0);
        let first_settled = record(&path, &first.id);
        let moved_in = today_task(&store, "same-day-second", "当天移入", 20);
        let moved_in_before = record(&path, &moved_in.id);

        for _ in 0..2 {
            let repeated = store.settle("2026-05-02").unwrap();
            assert_eq!((repeated.outcome.as_str(), repeated.moved), ("skipped", 0));
            assert_eq!(record(&path, &first.id), first_settled);
            assert_eq!(record(&path, &moved_in.id), moved_in_before);
        }
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-05-02")
        );

        assert_eq!(store.settle("2026-05-03").unwrap().moved, 0);
        assert_eq!(record(&path, &moved_in.id).0, "today");
        println!("SAME_DAY_REPEAT=SKIPPED REVISION_UNCHANGED=PASS NEXT_BOUNDARY=NO_MOVE");
    }

    #[test]
    fn a_gap_of_several_days_settles_only_the_current_date() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-06-01");
        let unfinished = today_task(&store, "gap-unfinished", "跨多日未完成", 60);
        let done = today_task(&store, "gap-done", "跨多日已完成", 100);
        let history_before = count(&path, "task_history");

        let settlement = store.settle("2026-06-05").unwrap();
        assert_eq!(
            (
                settlement.outcome.as_str(),
                settlement.moved,
                settlement.kept,
                settlement.missed_days
            ),
            ("settled", 0, 1, 3),
        );
        assert_eq!(settlement.previous_date.as_deref(), Some("2026-06-01"));
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-06-05")
        );
        assert_eq!(count(&path, "app_meta"), 1);
        assert_eq!(count(&path, "task_history"), history_before);
        assert_eq!(record(&path, &unfinished.id).0, "today");
        assert_eq!(record(&path, &done.id).0, "today");

        assert_eq!(store.settle("2026-06-05").unwrap().outcome, "skipped");
        assert_eq!(store.settle("2026-06-04").unwrap().outcome, "skipped");
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-06-05")
        );
        println!(
            "GAP_DAYS=4 MISSED=3 SINGLE_SETTLEMENT=PASS ROLLBACK=SKIPPED WATERMARK=2026-06-05"
        );
    }

    #[test]
    fn invalid_settlement_dates_are_rejected_as_validation_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let task = today_task(&store, "invalid-date", "日期校验", 40);
        let before = record(&path, &task.id);
        for date in [
            "",
            "2026-1-01",
            "2026-01-1",
            "2026-01-01 ",
            " 2026-01-01",
            "2026/01/01",
            "2026-00-01",
            "2026-13-01",
            "2026-01-00",
            "2026-01-32",
            "2025-02-29",
            "2026-02-30",
            "abcd-ef-gh",
            "2026-01-01T00:00:00",
            "２０２６-01-01",
        ] {
            assert_eq!(
                store.settle(date).unwrap_err().code,
                "VALIDATION",
                "date={date}"
            );
        }
        assert_eq!(app_meta(&path, "last_settled_date"), None);
        assert_eq!(record(&path, &task.id), before);

        assert_eq!(store.settle("2024-02-29").unwrap().outcome, "baseline");
        assert_eq!(record(&path, &task.id), before);
        println!("INVALID_DATES=VALIDATION WRITES=0 LEAP_DAY=BASELINE");
    }

    #[test]
    fn a_corrupted_settlement_watermark_is_a_storage_error_without_writing() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        let task = today_task(&store, "corrupt-watermark", "损坏水位", 40);
        let before = record(&path, &task.id);
        set_settled_date(&path, "2026-02-30");

        let error = store.settle("2026-03-01").unwrap_err();
        assert_eq!(error.code, "STORAGE");
        assert_eq!(record(&path, &task.id), before);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-02-30")
        );
        println!("CORRUPTED_WATERMARK=STORAGE TASK_UNCHANGED=PASS WATERMARK_NOT_REWRITTEN=PASS");
    }

    #[test]
    fn settlement_watermark_survives_reopen_and_blocks_a_second_run() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        {
            let store = TaskStore::open_at(&directory).unwrap();
            set_settled_date(&path, "2026-08-01");
            today_task(&store, "reopen-settle", "重启结算", 30);
            assert_eq!(store.settle("2026-08-02").unwrap().moved, 0);
        }
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-08-02")
        );

        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list().unwrap()[0].pool, "today");
        let repeated = reopened.settle("2026-08-02").unwrap();
        assert_eq!((repeated.outcome.as_str(), repeated.moved), ("skipped", 0));
        assert_eq!(reopened.list().unwrap()[0].revision, 3);
        assert_eq!(reopened.settle("2026-08-03").unwrap().moved, 0);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-08-03")
        );
        println!("REOPEN_WATERMARK=KEPT SECOND_RUN=SAME_DAY_SKIPPED NEXT_DAY=SETTLED");
    }

    #[test]
    fn settlement_does_not_pull_back_a_task_the_user_moved_out_of_today() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-09-01");
        let moved_out = today_task(&store, "moved-out", "用户已移出", 40);
        let still_today = today_task(&store, "still-today", "仍在今日", 60);
        let moved_out = store
            .move_to(&moved_out.id, "must", moved_out.revision)
            .unwrap();
        let moved_out_before = full_record(&path, &moved_out.id);
        let still_before = record(&path, &still_today.id);

        let settlement = store.settle("2026-09-02").unwrap();
        assert_eq!((settlement.moved, settlement.kept), (0, 0));
        assert_eq!(full_record(&path, &moved_out.id), moved_out_before);
        let (pool, revision, progress, _title, _description, _updated_at) =
            record(&path, &still_today.id);
        assert_eq!(
            (pool.as_str(), revision, progress),
            ("today", still_before.1, 60)
        );
        println!("USER_MOVED_OUT=UNTOUCHED UNTIMED_STAYS=1 MOVED=0");
    }

    #[test]
    fn concurrent_move_and_settlement_leave_one_consistent_winner() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-10-01");
        for (index, date) in ["2026-10-02", "2026-10-03", "2026-10-04"]
            .iter()
            .enumerate()
        {
            let task = today_task(&store, &format!("settle-race-{index}"), "并发结算", 40);
            let barrier = Arc::new(Barrier::new(2));
            let settle_store = store.clone();
            let settle_barrier = barrier.clone();
            let settle_date = date.to_string();
            let settle_handle = thread::spawn(move || {
                settle_barrier.wait();
                settle_store.settle(&settle_date)
            });
            let move_store = store.clone();
            let move_barrier = barrier.clone();
            let move_id = task.id.clone();
            let move_revision = task.revision;
            let move_handle = thread::spawn(move || {
                move_barrier.wait();
                move_store.move_to(&move_id, "must", move_revision)
            });
            let settlement = settle_handle.join().unwrap().unwrap();
            let moved_to_must = move_handle.join().unwrap();
            let (pool, revision, progress, _title, _description, _updated_at) =
                record(&path, &task.id);
            if settlement.moved == 1 {
                assert_eq!(
                    (pool.as_str(), revision, progress),
                    ("todo", task.revision + 1, 40)
                );
                assert_eq!(moved_to_must.unwrap_err().code, "CONFLICT");
            } else {
                assert_eq!(settlement.moved, 0);
                assert_eq!(moved_to_must.unwrap().pool, "must");
                assert_eq!(
                    (pool.as_str(), revision, progress),
                    ("must", task.revision + 1, 40)
                );
            }
            assert_eq!(history_of(&path, &task.id).len(), 1);
            assert_eq!(count(&path, "tasks"), (index + 1) as i64);
        }
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-10-04")
        );
        println!("CONCURRENT_SETTLE_MOVE=ONE_CONSISTENT_WINNER TASKS=3 HISTORY_UNCHANGED=PASS");
    }

    #[test]
    fn settlement_never_writes_task_history() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-11-01");
        let task = today_task(&store, "history-settle", "历史任务", 40);
        let edited = store
            .edit(&task.id, task.revision, "历史任务（已编辑）", "结算前描述")
            .unwrap();
        let history_before = history_of(&path, &edited.id);
        assert_eq!(history_before.len(), 2);
        let total_before = count(&path, "task_history");

        assert_eq!(store.settle("2026-11-02").unwrap().moved, 0);
        assert_eq!(history_of(&path, &edited.id), history_before);
        assert_eq!(count(&path, "task_history"), total_before);
        assert_eq!(record(&path, &edited.id).3, "历史任务（已编辑）");
        println!("SETTLEMENT_HISTORY_ROWS=0 TOTAL_UNCHANGED=2 MOVED=0");
    }

    #[test]
    fn settlement_leaves_archived_tasks_in_the_today_pool_alone() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-12-01");
        let archived_task = today_task(&store, "archived-settle", "归档任务", 40);
        let archived = store
            .archive(&archived_task.id, archived_task.revision)
            .unwrap();
        let archived_before = full_record(&path, &archived.id);
        let history_before = history_of(&path, &archived.id);
        let active = today_task(&store, "active-settle", "活动任务", 60);

        let settlement = store.settle("2026-12-02").unwrap();
        assert_eq!((settlement.moved, settlement.kept), (0, 0));
        assert_eq!(full_record(&path, &archived.id), archived_before);
        assert_eq!(history_of(&path, &archived.id), history_before);
        assert_eq!(record(&path, &active.id).0, "today");
        println!(
            "ARCHIVED_TODAY_TASK=UNTOUCHED ACTIVE_KEPT=1 MOVED=0 ARCHIVE_REVISION_UNCHANGED=4"
        );
    }

    #[test]
    fn settlement_ignores_converted_records_in_the_today_pool() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2027-01-01");
        let task = today_task(&store, "converted-settle", "转换记录", 40);
        let note = store
            .convert_task_to_note(&task.id, "converted-settle-key")
            .unwrap();
        let before = full_record(&path, &task.id);
        let converted_before = converted_at_of(&path, &task.id);
        assert!(converted_before.is_some());

        let settlement = store.settle("2027-01-02").unwrap();
        assert_eq!(
            (
                settlement.outcome.as_str(),
                settlement.moved,
                settlement.kept
            ),
            ("settled", 0, 0),
        );
        assert_eq!(full_record(&path, &task.id), before);
        assert_eq!(converted_at_of(&path, &task.id), converted_before);
        assert_eq!(store.list_notes().unwrap(), vec![note]);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2027-01-02")
        );
        println!("CONVERTED_TODAY_RECORD=UNTOUCHED NO_TRIGGER_ABORT=1 MOVED=0");
    }

    #[test]
    fn settlement_keeps_untimed_today_tasks_across_many_days() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-02-01");
        let task = today_task(&store, "untimed-stay", "无时间任务", 25);
        let before = record(&path, &task.id);
        for date in ["2026-02-02", "2026-02-03", "2026-02-04"] {
            let settlement = store.settle(date).unwrap();
            assert_eq!(
                (settlement.outcome.as_str(), settlement.moved),
                ("settled", 0)
            );
            assert_eq!(record(&path, &task.id), before);
        }
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-02-04")
        );
        println!("UNTIMED_TASK=STAYS_IN_TODAY DAYS=3 MOVED=0");
    }

    #[test]
    fn settlement_moves_only_tasks_whose_blocks_all_ended() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2026-07-01");
        let expired = today_task(&store, "expired-block", "已过期安排", 10);
        store
            .create_block(
                &expired.id,
                "2026-06-30T09:00",
                "2026-06-30T10:00",
                "expired-key",
            )
            .unwrap();
        let future = today_task(&store, "future-block", "未来安排", 20);
        store
            .create_block(
                &future.id,
                "2026-06-30T09:00",
                "2026-06-30T10:00",
                "past-key",
            )
            .unwrap();
        store
            .create_block(
                &future.id,
                "2026-07-02T09:00",
                "2026-07-02T10:00",
                "future-key",
            )
            .unwrap();
        let untimed = today_task(&store, "no-block", "无时间", 30);

        let settlement = store.settle("2026-07-02").unwrap();
        assert_eq!((settlement.moved, settlement.kept), (1, 0));
        assert_eq!(record(&path, &expired.id).0, "todo");
        assert_eq!(record(&path, &future.id).0, "today");
        assert_eq!(record(&path, &untimed.id).0, "today");
        println!("EXPIRED_BLOCK=MOVED FUTURE_BLOCK=KEPT UNTIMED=KEPT");
    }

    #[test]
    fn settlement_of_an_empty_today_pool_still_records_the_date() {
        let directory = isolated_dir();
        let path = directory.join("tasks.sqlite3");
        let store = TaskStore::open_at(&directory).unwrap();
        set_settled_date(&path, "2028-01-01");
        let todo_seed = store.create("empty-todo", "待办任务", "描述").unwrap();
        let todo = store
            .set_progress(&todo_seed.id, todo_seed.revision, 20)
            .unwrap();
        let must_seed = store.create("empty-must", "必做任务", "描述").unwrap();
        let must = store
            .move_to(&must_seed.id, "must", must_seed.revision)
            .unwrap();
        let todo_before = full_record(&path, &todo.id);
        let must_before = full_record(&path, &must.id);

        let settlement = store.settle("2028-01-02").unwrap();
        assert_eq!(
            (
                settlement.outcome.as_str(),
                settlement.moved,
                settlement.kept
            ),
            ("settled", 0, 0),
        );
        assert_eq!(full_record(&path, &todo.id), todo_before);
        assert_eq!(full_record(&path, &must.id), must_before);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2028-01-02")
        );
        assert_eq!(store.settle("2028-01-02").unwrap().outcome, "skipped");
        println!("EMPTY_TODAY_SETTLED MOVED=0 KEPT=0 DATE_RECORDED=1 REPEAT=SKIPPED");
    }

    #[test]
    fn version_three_database_upgrades_to_current_version_with_app_meta() {
        let directory = isolated_dir();
        let path = v3_database(&directory);
        assert_eq!(user_version(&path), 3);
        assert!(!table_exists(&path, "app_meta"));
        let records = v1_records(&path);
        let histories = v1_history(&path);

        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "app_meta"));
        assert_eq!(count(&path, "app_meta"), 0);
        assert_eq!(v1_records(&path), records);
        assert_eq!(v1_history(&path), histories);

        let baseline = store.settle("2026-01-01").unwrap();
        assert_eq!(baseline.outcome, "baseline");
        assert_eq!(record(&path, "v1-today").0, "today");
        assert_eq!(record(&path, "v1-today").2, 40);
        assert_eq!(
            app_meta(&path, "last_settled_date").as_deref(),
            Some("2026-01-01")
        );
        println!(
            "V3_TO_V10=PASS VERSION=10 APP_META=EMPTY ROWS=3 HISTORY=UNCHANGED BASELINE=NO_MOVE"
        );
    }

    #[test]
    fn failed_settlement_migration_rolls_back_to_version_three() {
        let directory = isolated_dir();
        let path = v3_database(&directory);
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("CREATE TABLE app_meta (legacy TEXT);")
            .unwrap();
        connection.close().unwrap();
        let before = fs::read(&path).unwrap();
        let records = v1_records(&path);
        let histories = v1_history(&path);

        assert_eq!(TaskStore::open_at(&directory).unwrap_err().code, "STORAGE");
        assert_eq!(user_version(&path), 3);
        assert_eq!(columns(&path, "app_meta"), vec!["legacy".to_string()]);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(v1_records(&path), records);
        assert_eq!(v1_history(&path), histories);

        let connection = Connection::open(&path).unwrap();
        connection.execute_batch("DROP TABLE app_meta;").unwrap();
        connection.close().unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert_eq!(count(&path, "app_meta"), 0);
        assert_eq!(store.list().unwrap().len(), 3);
        println!(
            "V4_MIGRATION_FAILURE=STORAGE ROLLBACK_TO_V3=PASS BYTES=UNCHANGED RETRY_V3_TO_V10=PASS"
        );
    }

    #[test]
    fn local_today_returns_a_valid_local_calendar_date() {
        let today = local_today().unwrap();
        validate_settlement_date(&today).unwrap();
        assert_eq!(today.len(), 10);
        println!("LOCAL_TODAY={today} FORMAT=YYYY-MM-DD VALID=PASS");
    }

    // ---- EP41: planned time blocks -------------------------------------------

    fn add_block(
        store: &TaskStore,
        task_id: &str,
        start_at: &str,
        end_at: &str,
    ) -> Result<TaskBlock, TaskError> {
        // The key only has to be unique per (task, start, end) inside one test.
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        task_id.hash(&mut hasher);
        start_at.hash(&mut hasher);
        end_at.hash(&mut hasher);
        let key = format!("test-{:016x}", hasher.finish());
        store.create_block(task_id, start_at, end_at, &key)
    }

    fn store_with_task() -> (PathBuf, TaskStore, Task) {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let task = store.create("block-key", "时间块任务", "描述").unwrap();
        (directory, store, task)
    }

    #[test]
    fn schedule_local_migration_keeps_ambiguous_values_and_backfills_unique_values() {
        if !local_time::current_zone_key()
            .unwrap()
            .starts_with("Eastern Standard Time|")
        {
            return;
        }
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..10], 10).unwrap();
        connection.execute("INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES ('legacy-time', 'legacy-time-key', '旧安排', '', 0, 'todo', 1)", []).unwrap();
        for (id, start, end) in [
            ("normal", "2026-03-08T01:00", "2026-03-08T04:00"),
            ("fold", "2026-11-01T01:30", "2026-11-01T03:00"),
            ("gap", "2026-03-08T02:30", "2026-03-08T04:00"),
        ] {
            connection.execute("INSERT INTO task_blocks (id, task_id, start_at, end_at, revision, creation_key) VALUES (?1, 'legacy-time', ?2, ?3, 1, ?1)", params![id, start, end]).unwrap();
        }
        drop(connection);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        let blocks = store.list_blocks("legacy-time").unwrap();
        let normal = blocks.iter().find(|block| block.id == "normal").unwrap();
        assert_eq!(
            (
                normal.start_at.as_str(),
                normal.end_at.as_str(),
                normal.elapsed_minutes,
                normal.time_issue
            ),
            ("2026-03-08T01:00", "2026-03-08T04:00", Some(120), None)
        );
        let fold = blocks.iter().find(|block| block.id == "fold").unwrap();
        assert_eq!(
            (
                fold.start_at.as_str(),
                fold.end_at.as_str(),
                fold.elapsed_minutes,
                fold.time_issue
            ),
            (
                "2026-11-01T01:30",
                "2026-11-01T03:00",
                None,
                Some("legacy_unresolved")
            )
        );
        let gap = blocks.iter().find(|block| block.id == "gap").unwrap();
        assert_eq!(
            (
                gap.start_at.as_str(),
                gap.end_at.as_str(),
                gap.elapsed_minutes,
                gap.time_issue
            ),
            (
                "2026-03-08T02:30",
                "2026-03-08T04:00",
                None,
                Some("legacy_unresolved")
            )
        );
        assert!(!store
            .planned_prompts("2026-11-01")
            .unwrap()
            .iter()
            .any(|item| item.task_id == "legacy-time"));
        drop(store);
        assert_eq!(
            TaskStore::open_at(&directory)
                .unwrap()
                .list_blocks("legacy-time")
                .unwrap(),
            blocks
        );
    }

    #[test]
    fn schedule_local_fold_gap_duration_retry_and_projection() {
        let zone = local_time::current_zone_key().unwrap();
        if !zone.starts_with("Eastern Standard Time|") {
            return;
        }
        let (directory, store, task) = store_with_task();
        let gap = store
            .create_block_with_time(
                &task.id,
                "2026-03-08T02:30",
                "2026-03-08T04:00",
                "gap",
                None,
                None,
                Some(&zone),
            )
            .unwrap_err();
        assert_eq!(gap.code, "TIME_UNAVAILABLE");
        let ambiguous = store
            .create_block_with_time(
                &task.id,
                "2026-11-01T01:30",
                "2026-11-01T02:30",
                "ambiguous",
                None,
                None,
                Some(&zone),
            )
            .unwrap_err();
        assert_eq!(ambiguous.code, "TIME_AMBIGUOUS");
        let fold = store
            .create_block_with_time(
                &task.id,
                "2026-11-01T01:30",
                "2026-11-01T01:30",
                "fold",
                Some("first"),
                Some("second"),
                Some(&zone),
            )
            .unwrap();
        assert_eq!(
            (
                fold.elapsed_minutes,
                fold.start_occurrence.as_deref(),
                fold.end_occurrence.as_deref()
            ),
            (Some(60), Some("first"), Some("second"))
        );
        assert_eq!(
            store
                .create_block_with_time(
                    &task.id,
                    "2026-11-01T01:30",
                    "2026-11-01T01:30",
                    "fold",
                    Some("first"),
                    Some("second"),
                    Some(&zone)
                )
                .unwrap()
                .id,
            fold.id
        );
        assert_eq!(
            store
                .create_block_with_time(
                    &task.id,
                    "2026-11-01T01:30",
                    "2026-11-01T01:30",
                    "fold",
                    Some("second"),
                    Some("first"),
                    Some(&zone)
                )
                .unwrap_err()
                .code,
            "TOKEN_CONFLICT"
        );
        let spring = store
            .create_block_with_time(
                &task.id,
                "2026-03-08T01:00",
                "2026-03-08T04:00",
                "spring",
                None,
                None,
                Some(&zone),
            )
            .unwrap();
        assert_eq!(spring.elapsed_minutes, Some(120));
        assert_eq!(
            store
                .update_block_with_time(
                    &spring.id,
                    "2026-03-08T04:00",
                    "2026-03-08T07:00",
                    spring.revision,
                    None,
                    None,
                    Some(&zone),
                    true
                )
                .unwrap_err()
                .code,
            "TIME_DURATION_CHANGED"
        );
        let other_zone = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let projected = project_block_in(spring.clone(), &other_zone, Some("simulated-other-zone"));
        assert_eq!(
            (
                projected.start_at.as_str(),
                projected.end_at.as_str(),
                projected.elapsed_minutes
            ),
            ("2026-03-08T01:00", "2026-03-08T03:00", Some(120))
        );
        assert_eq!(
            projected.occurrence_zone.as_deref(),
            Some("simulated-other-zone")
        );
        let unresolved = project_block_in(fold.clone(), &Local, Some("simulated-other-zone"));
        assert_eq!(
            (unresolved.start_utc_ms, unresolved.end_utc_ms),
            (None, None)
        );
        assert_eq!(
            (unresolved.time_issue, unresolved.elapsed_minutes),
            (Some("start_repeated"), Some(60))
        );
        let long = store
            .create_block_with_time(
                &task.id,
                "2026-03-07T23:00",
                "2026-03-09T00:00",
                "long",
                None,
                None,
                Some(&zone),
            )
            .unwrap();
        assert_eq!(long.elapsed_minutes, Some(1440));
        assert!(!block_overlaps_day(&long, "2026-03-09"));
        let shifted_long = project_block_in(long, &other_zone, Some("simulated-other-zone"));
        assert_eq!(
            (shifted_long.end_at.as_str(), shifted_long.elapsed_minutes),
            ("2026-03-08T23:00", Some(1440))
        );
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list_blocks(&task.id).unwrap().len(), 3);
        assert_eq!(
            reopened.planned_prompts("2026-11-01").unwrap()[0].block_count,
            1
        );
    }

    #[test]
    fn migrates_a_v4_database_to_current_version_and_keeps_tasks() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("PRAGMA application_id = 1413697108;")
            .unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..4], 4).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) \
             VALUES ('legacy-block', 'legacy-block-key', '升级前任务', '', 40, 'today', 1)",
            [],
        ).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 4);
        drop(connection);

        let store = TaskStore::open_at(&directory).unwrap();
        let tasks = store.list().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].title, "升级前任务");
        assert_eq!(tasks[0].progress, 40);
        let connection =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let blocks: i64 = connection
            .query_row("SELECT COUNT(*) FROM task_blocks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(blocks, 0);
        connection.close().unwrap();
        println!("V4_TO_V10=PASS USER_VERSION=10");
    }

    #[test]
    fn archived_and_converted_tasks_release_timeline_but_keep_plans_for_history() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let archived = store.create("timeline-archive", "归档排期", "").unwrap();
        let archived_block = store
            .create_block(
                &archived.id,
                "2099-10-01T09:00",
                "2099-10-01T10:00",
                "timeline-archive-block",
            )
            .unwrap();
        assert_eq!(
            store
                .list_blocks_range("2099-10-01", "2099-10-01")
                .unwrap()
                .len(),
            1
        );

        let archived = store.archive(&archived.id, archived.revision).unwrap();
        assert!(store
            .list_blocks_range("2099-10-01", "2099-10-01")
            .unwrap()
            .is_empty());
        assert_eq!(
            store.list_blocks(&archived.id).unwrap(),
            [archived_block.clone()]
        );
        let restored = store.restore(&archived.id, archived.revision).unwrap();
        assert_eq!(
            store.list_blocks_range("2099-10-01", "2099-10-01").unwrap(),
            [archived_block]
        );
        assert_eq!(restored.pool, "todo");

        let converted = store.create("timeline-convert", "转换排期", "").unwrap();
        let converted_block = store
            .create_block(
                &converted.id,
                "2099-10-02T11:00",
                "2099-10-02T12:00",
                "timeline-convert-block",
            )
            .unwrap();
        store
            .convert_task_to_note(&converted.id, "timeline-conversion")
            .unwrap();
        assert!(store
            .list_blocks_range("2099-10-02", "2099-10-02")
            .unwrap()
            .is_empty());
        assert_eq!(store.list_blocks(&converted.id).unwrap(), [converted_block]);
    }

    #[test]
    fn remove_blocks_from_beijing_day_slices_all_cross_midnight_cases_atomically() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let task = store.create("beijing-day-cut", "北京日裁切", "").unwrap();
        let zone = local_time::current_zone_key().unwrap();
        let (day_start, day_end) = beijing_day_bounds_seconds("2026-04-05").unwrap();

        // Fully inside the selected day: remove the block completely.
        schedule_block_from_utc_interval(
            &store,
            &task.id,
            &zone,
            "cut-inside",
            day_start + 10 * 3600,
            day_start + 11 * 3600,
        );
        // Crosses in from the previous day: retain only the previous-day part.
        schedule_block_from_utc_interval(
            &store,
            &task.id,
            &zone,
            "cut-from-previous",
            day_start - 2 * 3600,
            day_start + 2 * 3600,
        );
        // Crosses into the following day: retain only the following-day part.
        schedule_block_from_utc_interval(
            &store,
            &task.id,
            &zone,
            "cut-into-next",
            day_end - 2 * 3600,
            day_end + 2 * 3600,
        );
        // Spans the complete Beijing day: retain both outside segments.
        schedule_block_from_utc_interval(
            &store,
            &task.id,
            &zone,
            "cut-across-day",
            day_start - 2 * 3600,
            day_end + 2 * 3600,
        );
        // A second same-day block of the same task must be handled in the same edit.
        schedule_block_from_utc_interval(
            &store,
            &task.id,
            &zone,
            "cut-inside-second",
            day_start + 13 * 3600,
            day_start + 14 * 3600,
        );

        assert_eq!(
            store
                .remove_blocks_from_beijing_day(&task.id, "2026-04-05", "different-zone")
                .unwrap_err()
                .code,
            "TIME_ZONE_CHANGED"
        );
        assert_eq!(
            store.list_blocks(&task.id).unwrap().len(),
            5,
            "zone rejection must be atomic"
        );
        assert_eq!(
            store
                .remove_blocks_from_beijing_day(&task.id, "2026-04-05", &zone)
                .unwrap(),
            5
        );
        assert_eq!(
            store
                .remove_blocks_from_beijing_day(&task.id, "2026-04-05", &zone)
                .unwrap(),
            0
        );

        let mut intervals = store
            .list_blocks(&task.id)
            .unwrap()
            .into_iter()
            .map(|block| {
                let start = local_time::resolve_in(
                    &Local,
                    &block.start_at,
                    block.start_occurrence.as_deref(),
                )
                .unwrap()
                .timestamp;
                let end = start + block.elapsed_minutes.unwrap() * 60;
                (start, end)
            })
            .collect::<Vec<_>>();
        intervals.sort_unstable();
        assert_eq!(
            intervals,
            [
                (day_start - 2 * 3600, day_start),
                (day_start - 2 * 3600, day_start),
                (day_end, day_end + 2 * 3600),
                (day_end, day_end + 2 * 3600),
            ]
        );
        assert!(intervals
            .iter()
            .all(|(start, end)| *end <= day_start || *start >= day_end));
    }

    #[test]
    fn creates_and_lists_blocks_of_a_task() {
        let (_directory, store, task) = store_with_task();
        let first = add_block(&store, &task.id, "2026-11-02T09:00", "2026-11-02T10:30").unwrap();
        assert_eq!(first.revision, 1);
        let second = add_block(&store, &task.id, "2026-11-03T14:00", "2026-11-03T15:00").unwrap();
        let listed = store.list_blocks(&task.id).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, first.id);
        assert_eq!(listed[1].id, second.id);
        println!("BLOCKS_CREATED=2 LISTED={}", listed.len());
    }

    #[test]
    fn lists_blocks_inside_a_date_range_only() {
        let (_directory, store, task) = store_with_task();
        add_block(&store, &task.id, "2026-11-01T08:00", "2026-11-01T09:00").unwrap();
        add_block(&store, &task.id, "2026-11-02T08:00", "2026-11-02T09:00").unwrap();
        add_block(&store, &task.id, "2026-11-05T08:00", "2026-11-05T09:00").unwrap();
        let window = store.list_blocks_range("2026-11-02", "2026-11-03").unwrap();
        assert_eq!(window.len(), 1);
        assert_eq!(window[0].start_at, "2026-11-02T08:00");
        assert_eq!(
            store
                .list_blocks_range("2026-11-02", "2026-11-01")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            store
                .list_blocks_range("2026/11/02", "2026-11-03")
                .unwrap_err()
                .code,
            "VALIDATION"
        );

        // A block that starts the day before and ends inside the window still touches
        // the window's first day, so the query must return it.
        let overnight =
            add_block(&store, &task.id, "2026-11-04T22:00", "2026-11-05T01:30").unwrap();
        let touching = store.list_blocks_range("2026-11-05", "2026-11-05").unwrap();
        assert!(
            touching.iter().any(|block| block.id == overnight.id),
            "overnight block must overlap the next day"
        );
        println!("RANGE_FILTER=PASS OVERNIGHT_RANGE=PASS");
    }

    #[test]
    fn updates_a_block_and_rejects_a_stale_revision() {
        let (_directory, store, task) = store_with_task();
        let block = add_block(&store, &task.id, "2026-11-02T09:00", "2026-11-02T10:00").unwrap();
        let updated = store
            .update_block(
                &block.id,
                "2026-11-02T10:00",
                "2026-11-02T11:30",
                block.revision,
            )
            .unwrap();
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.end_at, "2026-11-02T11:30");
        assert_eq!(
            store
                .update_block(&block.id, "2026-11-02T12:00", "2026-11-02T13:00", 1)
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        println!("BLOCK_UPDATE=PASS STALE_REVISION=CONFLICT");
    }

    #[test]
    fn deletes_a_block_only_with_the_current_revision() {
        let (_directory, store, task) = store_with_task();
        let block = add_block(&store, &task.id, "2026-11-02T09:00", "2026-11-02T10:00").unwrap();
        assert_eq!(
            store.delete_block(&block.id, 99).unwrap_err().code,
            "CONFLICT"
        );
        assert_eq!(store.list_blocks(&task.id).unwrap().len(), 1);
        store.delete_block(&block.id, block.revision).unwrap();
        assert!(store.list_blocks(&task.id).unwrap().is_empty());
        println!("BLOCK_DELETE=PASS STALE_REVISION=CONFLICT");
    }

    #[test]
    fn rejects_invalid_block_spans() {
        let (_directory, store, task) = store_with_task();
        let cases = [
            ("2026-11-02T10:00", "2026-11-02T10:00"),
            ("2026-11-02T10:00", "2026-11-02T09:00"),
            ("2026-11-02T10:00", "2026-11-09T10:01"),
            ("2026-11-02 10:00", "2026-11-02T11:00"),
            ("2026-11-02T10:00", "2026-11-02T24:00"),
        ];
        for (start, end) in cases {
            let error = add_block(&store, &task.id, start, end).unwrap_err();
            assert_eq!(error.code, "VALIDATION", "case {start}~{end}");
            assert!(!error.message.is_empty());
        }
        println!("BLOCK_SPAN_VALIDATION=PASS CASES={}", cases.len());
    }

    #[test]
    fn refuses_a_block_for_a_missing_task() {
        let (_directory, store, _task) = store_with_task();
        let error = add_block(
            &store,
            "no-such-task",
            "2026-11-02T09:00",
            "2026-11-02T10:00",
        )
        .unwrap_err();
        assert_eq!(error.code, "NOT_FOUND");
        println!("MISSING_TASK=NOT_FOUND");
    }

    #[test]
    fn allows_overlapping_blocks_instead_of_moving_them() {
        let (_directory, store, task) = store_with_task();
        add_block(&store, &task.id, "2026-11-02T09:00", "2026-11-02T11:00").unwrap();
        add_block(&store, &task.id, "2026-11-02T10:00", "2026-11-02T12:00").unwrap();
        let listed = store.list_blocks(&task.id).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].start_at, "2026-11-02T09:00");
        assert_eq!(listed[1].start_at, "2026-11-02T10:00");
        println!("OVERLAP_ALLOWED=PASS COUNT=2");
    }

    #[test]
    fn block_minutes_span_months_and_years_exactly() {
        let start = local_minutes("2026-12-31T23:00").unwrap();
        let end = local_minutes("2027-01-01T01:00").unwrap();
        assert_eq!(end - start, 120);
        assert_eq!(local_minutes("2024-02-29T00:00").map(|m| m % 1440), Some(0));
        // A leap day that does not exist must not parse: the range query compares
        // the stored string, so a normalised wrong day would land in a wrong window.
        assert_eq!(local_minutes("2025-02-29T00:00"), None);
        assert_eq!(local_minutes("1900-02-29T00:00"), None);
        println!("CROSS_YEAR_MINUTES=120 INVALID_LEAP_DAY=REJECTED");
    }

    #[test]
    fn rejects_impossible_calendar_days_and_signed_fields() {
        let (_directory, store, task) = store_with_task();
        // Same-day windows keep the 24h cap out of the way: a rejected start must be
        // rejected for the calendar or the sign, not because the span grew too long.
        let windows = [
            ("2026-02-30T09:00", "2026-02-30T10:00"),
            ("2026-04-31T09:00", "2026-04-31T10:00"),
            ("2025-02-29T09:00", "2025-02-29T10:00"),
            ("2100-02-29T09:00", "2100-02-29T10:00"),
            ("2026-11-02T-1:00", "2026-11-02T10:00"),
            ("2026-11-02T+1:00", "2026-11-02T10:00"),
            ("2026-13-01T09:00", "2026-13-01T10:00"),
            ("2026-00-10T09:00", "2026-00-10T10:00"),
        ];
        for (start, end) in windows {
            let error = store
                .create_block(&task.id, start, end, "invalid-day-key")
                .unwrap_err();
            assert_eq!(error.code, "VALIDATION", "window {start}~{end}");
        }
        // The 400-year leap rule: 2000 is a leap year, 1900 and 2100 are not.
        assert!(local_minutes("2000-02-29T00:00").is_some());
        assert_eq!(local_minutes("1900-02-29T00:00"), None);
        assert_eq!(local_minutes("2100-02-29T00:00"), None);
        println!("INVALID_CALENDAR_AND_SIGNS=REJECTED LEAP_400=PASS");
    }

    #[test]
    fn create_block_is_idempotent_for_the_same_key() {
        let (_directory, store, task) = store_with_task();
        let first = store
            .create_block(&task.id, "2026-11-02T09:00", "2026-11-02T10:00", "idem-key")
            .unwrap();
        let second = store
            .create_block(&task.id, "2026-11-02T09:00", "2026-11-02T10:00", "idem-key")
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(store.list_blocks(&task.id).unwrap().len(), 1);
        let conflict = store
            .create_block(&task.id, "2026-11-02T09:00", "2026-11-02T11:00", "idem-key")
            .unwrap_err();
        assert_eq!(conflict.code, "TOKEN_CONFLICT");
        println!("BLOCK_CREATE_IDEMPOTENT=PASS TOKEN_CONFLICT=PASS");
    }

    #[test]
    fn concurrent_block_creation_with_one_key_creates_one_block() {
        let (_directory, store, task) = store_with_task();
        let barrier = Arc::new(Barrier::new(4));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let store = store.clone();
                let barrier = barrier.clone();
                let task_id = task.id.clone();
                thread::spawn(move || {
                    barrier.wait();
                    store
                        .create_block(
                            &task_id,
                            "2026-11-02T09:00",
                            "2026-11-02T10:00",
                            "concurrent-block",
                        )
                        .unwrap()
                })
            })
            .collect();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert!(
            results.windows(2).all(|pair| pair[0].id == pair[1].id),
            "all retries must return the same block"
        );
        assert_eq!(store.list_blocks(&task.id).unwrap().len(), 1);
        println!("CONCURRENT_BLOCK_CREATE=IDEMPOTENT ROWS=1");
    }

    #[test]
    fn update_and_delete_report_a_missing_block_as_not_found() {
        let (_directory, store, _task) = store_with_task();
        assert_eq!(
            store
                .update_block("no-such-block", "2026-11-02T09:00", "2026-11-02T10:00", 1)
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(
            store.delete_block("no-such-block", 1).unwrap_err().code,
            "NOT_FOUND"
        );
        println!("MISSING_BLOCK=NOT_FOUND");
    }

    // ---- EP48: deadline dates ------------------------------------------------

    #[test]
    fn deadline_table_starts_empty_at_current_schema_version() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "task_deadlines"));
        assert_eq!(
            columns(&path, "task_deadlines"),
            vec![
                "task_id",
                "deadline_date",
                "revision",
                "created_at",
                "updated_at"
            ],
        );
        assert!(store.list_deadlines().unwrap().is_empty());
        assert_eq!(count(&path, "task_deadlines"), 0);
        println!("DEADLINES_EMPTY=0 VERSION=9 TABLE=OK");
    }

    #[test]
    fn set_deadline_inserts_then_overwrites_and_bumps_the_revision() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let task_before = snapshot(&path, &task.id);
        let first = store.set_deadline(&task.id, "2026-11-02").unwrap();
        assert_eq!(
            (
                first.task_id.as_str(),
                first.deadline_date.as_str(),
                first.revision
            ),
            (task.id.as_str(), "2026-11-02", 1),
        );
        thread::sleep(Duration::from_millis(15));
        let second = store.set_deadline(&task.id, "2026-12-31").unwrap();
        assert_eq!(
            (second.deadline_date.as_str(), second.revision),
            ("2026-12-31", 2)
        );
        assert_eq!(second.created_at, first.created_at);
        assert!(
            second.updated_at > first.updated_at,
            "an overwrite must move updated_at forward"
        );
        assert_eq!(store.list_deadlines().unwrap(), vec![second.clone()]);
        assert_eq!(count(&path, "task_deadlines"), 1);
        // The deadline lives in its own table: the task row is untouched.
        assert_eq!(snapshot(&path, &task.id), task_before);
        println!("DEADLINE_SET=PASS OVERWRITE_REVISION=2 TASK_ROW_UNCHANGED=PASS");
    }

    #[test]
    fn set_deadline_rejects_invalid_calendar_dates_and_non_digits() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        for date in [
            "2026-02-30",
            "2026-13-01",
            "2026-11-aa",
            "2026-1-01",
            "2025-02-29",
            "2026-00-10",
            "",
        ] {
            let error = store.set_deadline(&task.id, date).unwrap_err();
            assert_eq!(error.code, "VALIDATION", "date {date:?}");
            assert_eq!(
                error.message, "日期必须是 YYYY-MM-DD 格式的有效本地日期。",
                "date {date:?}"
            );
        }
        assert_eq!(count(&path, "task_deadlines"), 0);
        println!("INVALID_DEADLINE_DATES=REJECTED CASES=7 ROWS=0");
    }

    #[test]
    fn set_deadline_for_a_missing_task_is_not_found() {
        let (directory, store, _task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        assert_eq!(
            store
                .set_deadline("no-such-task", "2026-11-02")
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(count(&path, "task_deadlines"), 0);
        println!("MISSING_TASK_DEADLINE=NOT_FOUND ROWS=0");
    }

    #[test]
    fn clear_deadline_removes_the_row_and_a_second_clear_is_not_found() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-02").unwrap();
        store.clear_deadline(&task.id).unwrap();
        assert!(store.list_deadlines().unwrap().is_empty());
        assert_eq!(count(&path, "task_deadlines"), 0);
        assert_eq!(
            store.clear_deadline(&task.id).unwrap_err().code,
            "NOT_FOUND"
        );
        // A later set starts a new row at revision 1 rather than reviving the old one.
        let again = store.set_deadline(&task.id, "2027-01-05").unwrap();
        assert_eq!(
            (again.deadline_date.as_str(), again.revision),
            ("2027-01-05", 1)
        );
        println!("DEADLINE_CLEAR=PASS SECOND_CLEAR=NOT_FOUND RESET_REVISION=1");
    }

    #[test]
    fn clear_deadline_without_a_deadline_is_not_found() {
        let (_directory, store, task) = store_with_task();
        assert_eq!(
            store.clear_deadline(&task.id).unwrap_err().code,
            "NOT_FOUND"
        );
        assert_eq!(
            store.clear_deadline("no-such-task").unwrap_err().code,
            "NOT_FOUND"
        );
        println!("CLEAR_WITHOUT_DEADLINE=NOT_FOUND");
    }

    #[test]
    fn listing_deadlines_orders_by_date_and_then_task() {
        let (_directory, store, _task) = store_with_task();
        let later = store.create("deadline-later", "较晚截止", "描述").unwrap();
        let earlier = store
            .create("deadline-earlier", "较早截止", "描述")
            .unwrap();
        store.set_deadline(&later.id, "2026-12-31").unwrap();
        store.set_deadline(&earlier.id, "2026-11-02").unwrap();
        let listed = store.list_deadlines().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].task_id, earlier.id);
        assert_eq!(listed[1].task_id, later.id);
        println!("DEADLINE_ORDER=DATE_ASC PASS");
    }

    #[test]
    fn deleting_a_task_cascades_only_its_deadline() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let other = store.create("cascade-other", "另一个任务", "描述").unwrap();
        store.set_deadline(&task.id, "2026-11-02").unwrap();
        store.set_deadline(&other.id, "2026-11-03").unwrap();
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        // task_history has no ON DELETE CASCADE, so it is removed first; the
        // deadline row must disappear purely through the tasks foreign key.
        connection
            .execute("DELETE FROM task_history WHERE task_id = ?1", [&task.id])
            .unwrap();
        connection
            .execute("DELETE FROM tasks WHERE id = ?1", [&task.id])
            .unwrap();
        let orphans: i64 = connection
            .query_row(
                "SELECT count(*) FROM task_deadlines WHERE task_id = ?1",
                [&task.id],
                |row| row.get(0),
            )
            .unwrap();
        connection.close().unwrap();
        assert_eq!(orphans, 0);
        let listed = store.list_deadlines().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].task_id, other.id);
        println!("TASK_DELETE_CASCADES_DEADLINE=PASS OTHER_ROW=KEPT");
    }

    // ---- EP56: F11 reminder data layer ---------------------------------------

    fn reminder_task(store: &TaskStore, key: &str, title: &str) -> Task {
        store.create(key, title, "描述").unwrap()
    }

    fn reminder_task_at(
        store: &TaskStore,
        key: &str,
        title: &str,
        deadline: &str,
        mode: &str,
    ) -> Task {
        let task = reminder_task(store, key, title);
        store.set_deadline(&task.id, deadline).unwrap();
        store.set_reminder_mode(&task.id, mode).unwrap();
        task
    }

    fn index_exists(path: &Path, name: &str) -> bool {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                [name],
                |row| row.get(0),
            )
            .unwrap();
        connection.close().unwrap();
        count == 1
    }

    fn calendar_index(date: &str) -> i64 {
        let (year, month, day) = local_date_parts(date).unwrap();
        days_from_civil(year, month, day)
    }

    #[test]
    fn reminder_tables_start_empty_at_current_schema_version() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "task_reminders"));
        assert!(table_exists(&path, "reminder_events"));
        assert_eq!(
            columns(&path, "task_reminders"),
            vec!["task_id", "mode", "revision", "updated_at"],
        );
        assert_eq!(
            columns(&path, "reminder_events"),
            vec![
                "id",
                "task_id",
                "mode",
                "due_date",
                "fired_on",
                "outcome",
                "attempts",
                "created_at"
            ],
        );
        assert!(index_exists(&path, "reminder_events_dedupe"));
        assert!(store.list_reminder_modes().unwrap().is_empty());
        assert!(store.list_reminder_events().unwrap().is_empty());
        assert_eq!(
            (
                count(&path, "task_reminders"),
                count(&path, "reminder_events")
            ),
            (0, 0)
        );
        println!("REMINDER_TABLES_EMPTY=0 VERSION=9 UNIQUE_INDEX=OK");
    }

    #[test]
    fn set_reminder_mode_validates_the_mode_and_the_task() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        for mode in ["", "D", "a", "ab", "A ", "0"] {
            let error = store.set_reminder_mode(&task.id, mode).unwrap_err();
            assert_eq!(error.code, "VALIDATION", "mode {mode:?}");
            assert_eq!(
                error.message, "提醒模式无效：只支持 A、B 或 C。",
                "mode {mode:?}"
            );
        }
        assert_eq!(count(&path, "task_reminders"), 0);
        assert_eq!(
            store
                .set_reminder_mode("no-such-task", "A")
                .unwrap_err()
                .code,
            "NOT_FOUND"
        );
        assert_eq!(
            store.set_reminder_mode("", "A").unwrap_err().code,
            "VALIDATION"
        );
        assert!(store.list_reminder_modes().unwrap().is_empty());
        println!("REMINDER_MODE_INVALID=VALIDATION TASK_MISSING=NOT_FOUND ROWS=0");
    }

    #[test]
    fn set_reminder_mode_inserts_then_bumps_the_revision() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let first = store.set_reminder_mode(&task.id, "A").unwrap();
        assert_eq!(
            (first.task_id.as_str(), first.mode, first.revision),
            (task.id.as_str(), ReminderMode::A, 1)
        );
        thread::sleep(Duration::from_millis(15));
        let second = store.set_reminder_mode(&task.id, "A").unwrap();
        assert_eq!(second.revision, 2);
        assert!(
            second.updated_at > first.updated_at,
            "a save must move updated_at forward"
        );
        let third = store.set_reminder_mode(&task.id, "B").unwrap();
        assert_eq!((third.mode, third.revision), (ReminderMode::B, 3));
        assert_eq!(store.list_reminder_modes().unwrap(), vec![third]);
        assert_eq!(count(&path, "task_reminders"), 1);
        println!("REMINDER_MODE_SET=PASS RESAVE_REVISION=2 SWITCH_TO_B=PASS ROWS=1");
    }

    #[test]
    fn mode_a_fires_once_on_each_of_the_three_days_before_the_deadline() {
        let (_directory, store, task) = store_with_task();
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let mut fired = Vec::new();
        for today in ["2026-10-31", "2026-11-01", "2026-11-02"] {
            let due = store.due_reminders(today).unwrap();
            assert_eq!(due.len(), 1, "today {today}");
            assert_eq!(
                (
                    due[0].task_id.as_str(),
                    due[0].mode,
                    due[0].due_date.as_str()
                ),
                (task.id.as_str(), ReminderMode::A, "2026-11-03"),
            );
            assert!(
                (1..=3).contains(&due[0].days_left),
                "days_left {}",
                due[0].days_left
            );
            fired.push(
                store
                    .record_reminder(&task.id, "2026-11-03", today, "delivered", "A")
                    .unwrap(),
            );
            assert!(
                store.due_reminders(today).unwrap().is_empty(),
                "a fired reminder must not be due again on {today}"
            );
        }
        let events = store.list_reminder_events().unwrap();
        assert_eq!(events, fired);
        assert_eq!(events.len(), 3);
        let days: Vec<i64> = events
            .iter()
            .map(|event| calendar_index(&event.fired_on))
            .collect();
        assert_eq!(
            days,
            vec![days[0], days[0] + 1, days[0] + 2],
            "the three dates must be consecutive calendar days"
        );
        assert_eq!(
            days[2] + 1,
            calendar_index("2026-11-03"),
            "the third reminder is D-1"
        );
        // The deadline day itself is never an active-reminder date.
        assert!(store.due_reminders("2026-11-03").unwrap().is_empty());
        assert_eq!(store.due_reminders("2026-11-04").unwrap().len(), 0);
        println!("MODE_A_THREE_DAYS=PASS EVENTS=3 DEADLINE_DAY=NO_FIRE");
    }

    #[test]
    fn mode_a_does_not_fire_twice_on_the_same_natural_date() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        // Checking is not firing: two checks on the same day both report the task.
        assert_eq!(store.due_reminders("2026-10-31").unwrap().len(), 1);
        assert_eq!(store.due_reminders("2026-10-31").unwrap().len(), 1);
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        let second = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(count(&path, "reminder_events"), 1);
        assert!(store.due_reminders("2026-10-31").unwrap().is_empty());
        println!("MODE_A_SAME_DAY=ONCE CHECKS=2 EVENTS=1");
    }

    #[test]
    fn mode_b_fires_only_once_per_deadline() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "B").unwrap();
        assert_eq!(store.due_reminders("2026-10-31").unwrap().len(), 1);
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "B")
            .unwrap();
        // The window is not over, but this deadline already fired once.
        assert!(store.due_reminders("2026-11-01").unwrap().is_empty());
        assert!(store.due_reminders("2026-11-02").unwrap().is_empty());
        // A caller that reports another firing date gets the recorded event back
        // rather than a second reminder for the same deadline.
        let again = store
            .record_reminder(&task.id, "2026-11-03", "2026-11-01", "delivered", "B")
            .unwrap();
        assert_eq!(again, first);
        assert_eq!(count(&path, "reminder_events"), 1);
        println!("MODE_B_PER_DEADLINE=ONCE EVENTS=1 SECOND_FIRED_ON=RETURNED_EXISTING");
    }

    #[test]
    fn mode_c_never_becomes_due_and_cannot_record() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        // Before a mode is chosen the effective mode is the default C.
        for today in ["2026-10-31", "2026-11-01", "2026-11-02"] {
            assert!(
                store.due_reminders(today).unwrap().is_empty(),
                "default C on {today}"
            );
        }
        let chosen = store.set_reminder_mode(&task.id, "C").unwrap();
        assert_eq!(chosen.mode, ReminderMode::DEFAULT);
        for today in ["2026-10-31", "2026-11-01", "2026-11-02"] {
            assert!(
                store.due_reminders(today).unwrap().is_empty(),
                "chosen C on {today}"
            );
        }
        let error = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "C")
            .unwrap_err();
        assert_eq!(error.code, "VALIDATION");
        assert_eq!(count(&path, "reminder_events"), 0);
        println!("MODE_C_DUE=0 DEFAULT_C_DUE=0 RECORD=VALIDATION");
    }

    #[test]
    fn completed_archived_and_converted_tasks_are_not_due() {
        let (directory, store, _task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let completed =
            reminder_task_at(&store, "reminder-complete", "已完成任务", "2026-11-03", "A");
        store
            .set_progress(&completed.id, completed.revision, 100)
            .unwrap();
        let archived =
            reminder_task_at(&store, "reminder-archived", "已归档任务", "2026-11-03", "A");
        store.archive(&archived.id, archived.revision).unwrap();
        let converted = reminder_task_at(
            &store,
            "reminder-converted",
            "只读转换任务",
            "2026-11-03",
            "B",
        );
        store
            .convert_task_to_note(&converted.id, "reminder-converted-note")
            .unwrap();
        assert!(store.due_reminders("2026-10-31").unwrap().is_empty());
        assert_eq!(count(&path, "reminder_events"), 0);
        // Restoring the archived task makes it eligible again on the same day.
        let archived_now = store.list_archived().unwrap().pop().unwrap();
        store
            .restore(&archived_now.id, archived_now.revision)
            .unwrap();
        let due = store.due_reminders("2026-10-31").unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].task_id, archived.id);
        println!("STOP_100=PASS STOP_ARCHIVED=PASS STOP_D7=PASS ARCHIVE_RESTORE_ELIGIBLE=PASS");
    }

    #[test]
    fn reminder_stale_mode_is_not_reclassified() {
        let (_directory, store, task) = store_with_task();
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let pending = store.due_reminders("2026-11-01").unwrap().pop().unwrap();
        store.set_reminder_mode(&task.id, "B").unwrap();
        let error = store
            .record_reminder(
                &task.id,
                &pending.due_date,
                "2026-11-01",
                "delivered",
                pending.mode.as_str(),
            )
            .unwrap_err();
        assert_eq!(error.code, "NO_LONGER_ELIGIBLE");
        assert!(store.list_reminder_events().unwrap().is_empty());
        assert_eq!(
            store.due_reminders("2026-11-01").unwrap()[0].mode,
            ReminderMode::B
        );

        let pending_b = store.due_reminders("2026-11-01").unwrap().pop().unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let error = store
            .record_reminder(
                &task.id,
                &pending_b.due_date,
                "2026-11-01",
                "delivered",
                pending_b.mode.as_str(),
            )
            .unwrap_err();
        assert_eq!(error.code, "NO_LONGER_ELIGIBLE");
        assert_eq!(
            store.due_reminders("2026-11-01").unwrap()[0].mode,
            ReminderMode::A
        );

        let pending_a = store.due_reminders("2026-11-01").unwrap().pop().unwrap();
        store.set_reminder_mode(&task.id, "C").unwrap();
        let error = store
            .record_reminder(
                &task.id,
                &pending_a.due_date,
                "2026-11-01",
                "delivered",
                pending_a.mode.as_str(),
            )
            .unwrap_err();
        assert_eq!(error.code, "NO_LONGER_ELIGIBLE");
        assert!(store.list_reminder_events().unwrap().is_empty());
        assert!(store.due_reminders("2026-11-01").unwrap().is_empty());
    }

    #[test]
    fn reminder_stale_deadline_is_not_recorded() {
        let (_directory, store, task) = store_with_task();
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "B").unwrap();
        let pending = store.due_reminders("2026-11-01").unwrap().pop().unwrap();
        store.set_deadline(&task.id, "2026-11-04").unwrap();
        let error = store
            .record_reminder(
                &task.id,
                &pending.due_date,
                "2026-11-01",
                "delivered",
                pending.mode.as_str(),
            )
            .unwrap_err();
        assert_eq!(error.code, "NO_LONGER_ELIGIBLE");
        assert!(store.list_reminder_events().unwrap().is_empty());
        assert_eq!(
            store.due_reminders("2026-11-01").unwrap()[0].due_date,
            "2026-11-04"
        );
    }

    #[test]
    fn reminder_stale_cleared_deadline_is_not_recorded() {
        let (_directory, store, task) = store_with_task();
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let pending = store.due_reminders("2026-11-01").unwrap().pop().unwrap();
        store.clear_deadline(&task.id).unwrap();
        let error = store
            .record_reminder(
                &task.id,
                &pending.due_date,
                "2026-11-01",
                "delivered",
                pending.mode.as_str(),
            )
            .unwrap_err();
        assert_eq!(error.code, "NO_LONGER_ELIGIBLE");
        assert!(store.list_reminder_events().unwrap().is_empty());
        assert!(store.due_reminders("2026-11-01").unwrap().is_empty());
    }

    #[test]
    fn reminder_stale_retry_keeps_existing_event() {
        let (_directory, store, task) = store_with_task();
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-11-01", "delivered", "A")
            .unwrap();
        store.set_deadline(&task.id, "2026-11-04").unwrap();
        let retry = store
            .record_reminder(&task.id, "2026-11-03", "2026-11-01", "delivered", "A")
            .unwrap();
        assert_eq!(retry, first);
        assert_eq!(store.list_reminder_events().unwrap().len(), 1);
    }

    #[test]
    fn reminder_stop_reactivation_keeps_history_and_deadline() {
        let (directory, store, _task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let task = reminder_task_at(
            &store,
            "reminder-reactivate-a",
            "提醒恢复 A",
            "2026-11-03",
            "A",
        );
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-11-01", "delivered", "A")
            .unwrap();
        let completed = store.set_progress(&task.id, task.revision, 100).unwrap();
        assert!(store.due_reminders("2026-11-02").unwrap().is_empty());
        // Retrying the already-recorded operation stays idempotent, but a new
        // event for a completed task must not be created.
        assert_eq!(
            store
                .record_reminder(&task.id, "2026-11-03", "2026-11-01", "delivered", "A")
                .unwrap(),
            first
        );
        assert_eq!(
            store
                .record_reminder(&task.id, "2026-11-03", "2026-11-02", "delivered", "A")
                .unwrap_err()
                .code,
            "NO_LONGER_ELIGIBLE"
        );
        assert_eq!(count(&path, "reminder_events"), 1);
        let incomplete = store
            .set_progress(&task.id, completed.revision, 50)
            .unwrap();
        assert!(
            store.due_reminders("2026-11-01").unwrap().is_empty(),
            "already shown on that date"
        );
        assert_eq!(store.due_reminders("2026-11-02").unwrap().len(), 1);
        let archived = store.archive(&task.id, incomplete.revision).unwrap();
        assert!(store.due_reminders("2026-11-02").unwrap().is_empty());
        assert_eq!(
            store
                .record_reminder(&task.id, "2026-11-03", "2026-11-02", "delivered", "A")
                .unwrap_err()
                .code,
            "NO_LONGER_ELIGIBLE"
        );
        store.restore(&task.id, archived.revision).unwrap();
        assert_eq!(
            store.due_reminders("2026-11-02").unwrap().len(),
            1,
            "not previously shown on this date"
        );
        store
            .record_reminder(&task.id, "2026-11-03", "2026-11-02", "delivered", "A")
            .unwrap();
        assert!(store.due_reminders("2026-11-02").unwrap().is_empty());
        assert_eq!(
            store.list_deadlines().unwrap()[0].deadline_date,
            "2026-11-03"
        );

        let other = reminder_task_at(
            &store,
            "reminder-reactivate-b",
            "提醒恢复 B",
            "2026-11-03",
            "B",
        );
        store
            .record_reminder(&other.id, "2026-11-03", "2026-11-01", "delivered", "B")
            .unwrap();
        let done = store.set_progress(&other.id, other.revision, 100).unwrap();
        let reopened = store.set_progress(&other.id, done.revision, 20).unwrap();
        let archived = store.archive(&other.id, reopened.revision).unwrap();
        store.restore(&other.id, archived.revision).unwrap();
        assert!(
            store.due_reminders("2026-11-02").unwrap().is_empty(),
            "B already shown for this deadline"
        );
    }

    #[test]
    fn a_deadline_on_the_day_or_already_past_is_not_due() {
        let (_directory, store, _task) = store_with_task();
        let on_the_day = reminder_task_at(&store, "reminder-today", "当天到期", "2026-11-03", "A");
        let past = reminder_task_at(&store, "reminder-past", "已经逾期", "2026-11-02", "A");
        let far = reminder_task_at(&store, "reminder-far", "还早", "2026-11-07", "A");
        let edge = reminder_task_at(&store, "reminder-edge", "恰好三天", "2026-11-06", "A");
        let due = store.due_reminders("2026-11-03").unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(
            (due[0].task_id.as_str(), due[0].days_left),
            (edge.id.as_str(), 3)
        );
        for skipped in [&on_the_day, &past, &far] {
            assert!(
                due.iter().all(|reminder| reminder.task_id != skipped.id),
                "must not be due: {}",
                skipped.title
            );
        }
        println!("DEADLINE_DAY=NO_FIRE PAST=NO_FIRE TOO_FAR=NO_FIRE D_MINUS_3=PASS");
    }

    #[test]
    fn changing_the_deadline_starts_a_new_round() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        // A keeps at most one reminder per natural date: retargeting the deadline
        // to another in-window date the same day neither re-fires nor rewrites
        // the event that already fired today.
        store.set_deadline(&task.id, "2026-11-02").unwrap();
        assert!(store.due_reminders("2026-10-31").unwrap().is_empty());
        assert_eq!(
            store
                .record_reminder(&task.id, "2026-11-02", "2026-10-31", "delivered", "A")
                .unwrap(),
            first
        );
        assert_eq!(count(&path, "reminder_events"), 1);
        // A new due date qualifies normally on a later day, so a round that
        // started after the first reminder is not lost.
        store.set_deadline(&task.id, "2026-11-04").unwrap();
        assert!(store.due_reminders("2026-10-31").unwrap().is_empty());
        let due = store.due_reminders("2026-11-01").unwrap();
        assert_eq!((due.len(), due[0].due_date.as_str()), (1, "2026-11-04"));
        store
            .record_reminder(&task.id, "2026-11-04", "2026-11-01", "delivered", "A")
            .unwrap();
        assert_eq!(count(&path, "reminder_events"), 2);

        // B is keyed by the deadline instead: moving the deadline to another
        // in-window date the same day fires the new round once.
        let b_task = reminder_task(&store, "reminder-round-b", "B 新轮次");
        store.set_deadline(&b_task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&b_task.id, "B").unwrap();
        store
            .record_reminder(&b_task.id, "2026-11-03", "2026-10-31", "delivered", "B")
            .unwrap();
        store.set_deadline(&b_task.id, "2026-11-02").unwrap();
        let same_day = store.due_reminders("2026-10-31").unwrap();
        let b_due = same_day
            .iter()
            .find(|reminder| reminder.task_id == b_task.id)
            .expect("a new due date is a new B round");
        assert_eq!(b_due.due_date, "2026-11-02");
        store
            .record_reminder(&b_task.id, "2026-11-02", "2026-10-31", "delivered", "B")
            .unwrap();
        assert_eq!(
            store
                .list_reminder_events()
                .unwrap()
                .iter()
                .filter(|event| event.task_id == b_task.id)
                .count(),
            2
        );
        assert!(store
            .due_reminders("2026-10-31")
            .unwrap()
            .iter()
            .all(|reminder| reminder.task_id != b_task.id));
        println!("DEADLINE_CHANGE=NEW_ROUND A_SAME_DAY=ONCE A_EVENTS=2 B_SAME_DAY_NEW_ROUND=PASS B_EVENTS=2");
    }

    #[test]
    fn reminder_dates_are_validated_and_not_normalised() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        for today in [
            "2026-02-30",
            "2026-13-01",
            "2026-11-aa",
            "2026-1-01",
            "",
            "2025-02-29",
        ] {
            let error = store.due_reminders(today).unwrap_err();
            assert_eq!(error.code, "VALIDATION", "today {today:?}");
            assert_eq!(
                error.message, "日期必须是 YYYY-MM-DD 格式的有效本地日期。",
                "today {today:?}"
            );
        }
        for (due_date, fired_on) in [
            ("2026-02-30", "2026-10-31"),
            ("2026-11-03", "2026-10-32"),
            ("", "2026-10-31"),
        ] {
            assert_eq!(
                store
                    .record_reminder(&task.id, due_date, fired_on, "delivered", "A")
                    .unwrap_err()
                    .code,
                "VALIDATION",
                "due {due_date:?} fired {fired_on:?}",
            );
        }
        assert_eq!(count(&path, "reminder_events"), 0);
        // A leap day and both sides of a DST change are plain calendar dates here.
        store.set_deadline(&task.id, "2028-03-01").unwrap();
        let leap = store.due_reminders("2028-02-29").unwrap();
        assert_eq!((leap.len(), leap[0].days_left), (1, 1));
        store.set_deadline(&task.id, "2027-03-17").unwrap();
        assert_eq!(store.due_reminders("2027-03-14").unwrap()[0].days_left, 3);
        println!("INVALID_DATES=VALIDATION LEAP_DAY=PASS DST_BOUNDARY=PASS");
    }

    #[test]
    fn record_reminder_is_idempotent_and_validates_the_outcome() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        let first = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        assert_eq!(first.outcome, "delivered");
        assert_eq!(first.attempts, 1);
        let repeat = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        assert_eq!(repeat, first);
        let other_outcome = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "failed", "A")
            .unwrap();
        assert_eq!(
            other_outcome, first,
            "the same natural key keeps the recorded event"
        );
        assert_eq!(count(&path, "reminder_events"), 1);
        for outcome in ["", "seen", "DELIVERED", "pending "] {
            assert_eq!(
                store
                    .record_reminder(&task.id, "2026-11-03", "2026-11-02", outcome, "A")
                    .unwrap_err()
                    .code,
                "VALIDATION",
                "outcome {outcome:?}",
            );
        }
        assert_eq!(count(&path, "reminder_events"), 1);
        println!("REMINDER_EVENT_IDEMPOTENT=PASS OUTCOME_INVALID=VALIDATION ROWS=1");
    }

    /// EP58: the background startup check records `shown-startup`, and that row is
    /// the same natural-key event the in-app banner would otherwise record as
    /// `delivered`; a repeat keeps the first outcome and never writes a second row.
    #[test]
    fn shown_startup_outcome_is_accepted_and_dedupes_the_banner() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        assert_eq!(store.due_reminders("2026-10-31").unwrap().len(), 1);
        let event = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "shown-startup", "A")
            .unwrap();
        assert_eq!(event.outcome, "shown-startup");
        assert!(
            store.due_reminders("2026-10-31").unwrap().is_empty(),
            "a startup event counts as fired for the same-day A dedupe"
        );
        let delivered = store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        assert_eq!(
            delivered, event,
            "the banner's delivered report keeps the startup event"
        );
        assert_eq!(count(&path, "reminder_events"), 1);
        println!("SHOWN_STARTUP_OUTCOME=PASS DEDUPE=BANNER_NO_SECOND_EVENT");
    }

    #[test]
    fn deleting_a_task_cascades_its_reminder_rows() {
        let (directory, store, task) = store_with_task();
        let path = directory.join(DATABASE_FILE_NAME);
        let other = reminder_task(&store, "reminder-cascade-other", "另一个任务");
        store.set_deadline(&task.id, "2026-11-03").unwrap();
        store.set_reminder_mode(&task.id, "A").unwrap();
        store
            .record_reminder(&task.id, "2026-11-03", "2026-10-31", "delivered", "A")
            .unwrap();
        store.set_deadline(&other.id, "2026-11-04").unwrap();
        store.set_reminder_mode(&other.id, "B").unwrap();
        store
            .record_reminder(&other.id, "2026-11-04", "2026-10-31", "delivered", "B")
            .unwrap();
        let connection = Connection::open(&path).unwrap();
        connection
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        // task_history has no ON DELETE CASCADE, so it is removed first; the
        // reminder rows must disappear purely through the tasks foreign key.
        connection
            .execute("DELETE FROM task_history WHERE task_id = ?1", [&task.id])
            .unwrap();
        connection
            .execute("DELETE FROM tasks WHERE id = ?1", [&task.id])
            .unwrap();
        let reminder_rows: i64 = connection
            .query_row(
                "SELECT count(*) FROM task_reminders WHERE task_id = ?1",
                [&task.id],
                |row| row.get(0),
            )
            .unwrap();
        let event_rows: i64 = connection
            .query_row(
                "SELECT count(*) FROM reminder_events WHERE task_id = ?1",
                [&task.id],
                |row| row.get(0),
            )
            .unwrap();
        connection.close().unwrap();
        assert_eq!((reminder_rows, event_rows), (0, 0));
        let modes = store.list_reminder_modes().unwrap();
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].task_id, other.id);
        assert_eq!(store.list_reminder_events().unwrap().len(), 1);
        assert_eq!(store.list_reminder_events().unwrap()[0].task_id, other.id);
        println!("TASK_DELETE_CASCADES_REMINDERS=PASS OTHER_ROWS=KEPT");
    }

    #[test]
    fn due_reminders_are_ordered_by_deadline_then_title() {
        let (_directory, store, _task) = store_with_task();
        let later_b = reminder_task_at(
            &store,
            "reminder-order-late-b",
            "同一截止 B",
            "2026-11-03",
            "A",
        );
        let later_a = reminder_task_at(
            &store,
            "reminder-order-late-a",
            "同一截止 A",
            "2026-11-03",
            "A",
        );
        let earlier = reminder_task_at(
            &store,
            "reminder-order-early",
            "更早截止",
            "2026-11-01",
            "B",
        );
        let due = store.due_reminders("2026-10-31").unwrap();
        let ids: Vec<&str> = due
            .iter()
            .map(|reminder| reminder.task_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                earlier.id.as_str(),
                later_a.id.as_str(),
                later_b.id.as_str()
            ]
        );
        let days: Vec<i64> = due.iter().map(|reminder| reminder.days_left).collect();
        assert_eq!(days, vec![1, 3, 3]);
        println!("DUE_ORDER=DEADLINE_THEN_TITLE PASS");
    }

    #[test]
    fn version_seven_database_upgrades_to_current_and_keeps_deadlines() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..7], 7).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) \
             VALUES ('legacy-reminder', 'legacy-reminder-key', '升级前任务', '', 40, 'today', 1)",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO task_deadlines (task_id, deadline_date, revision) VALUES ('legacy-reminder', '2026-12-30', 2)",
            [],
        ).unwrap();
        drop(connection);
        assert_eq!(user_version(&path), 7);
        assert!(!table_exists(&path, "task_reminders"));
        assert!(!table_exists(&path, "reminder_events"));

        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "task_reminders"));
        assert!(table_exists(&path, "reminder_events"));
        let deadlines = store.list_deadlines().unwrap();
        assert_eq!(deadlines.len(), 1);
        assert_eq!(
            (
                deadlines[0].task_id.as_str(),
                deadlines[0].deadline_date.as_str(),
                deadlines[0].revision
            ),
            ("legacy-reminder", "2026-12-30", 2),
        );
        // Without a stored choice the upgraded task is C: no active reminder.
        assert!(store.list_reminder_modes().unwrap().is_empty());
        assert!(store.due_reminders("2026-12-27").unwrap().is_empty());
        let state = store.set_reminder_mode("legacy-reminder", "A").unwrap();
        assert_eq!((state.mode, state.revision), (ReminderMode::A, 1));
        let due = store.due_reminders("2026-12-27").unwrap();
        assert_eq!((due.len(), due[0].days_left), (1, 3));
        println!(
            "V7_TO_V10=PASS USER_VERSION=10 REMINDER_TABLES=OK DEADLINE_KEPT DEFAULT_C=NO_FIRE"
        );
    }

    fn planned_test_task(store: &TaskStore, key: &str, start: &str, end: &str) -> Task {
        let task = store.create(key, key, "隔离测试").unwrap();
        store
            .create_block(&task.id, start, end, &format!("{key}-block"))
            .unwrap();
        task
    }

    #[test]
    fn planned_prompt_groups_and_filters_current_plans() {
        let (_directory, store, task) = store_with_task();
        store
            .create_block(
                &task.id,
                "2026-11-02T09:00",
                "2026-11-02T10:00",
                "planned-first",
            )
            .unwrap();
        store
            .create_block(
                &task.id,
                "2026-11-02T15:00",
                "2026-11-02T16:00",
                "planned-second",
            )
            .unwrap();
        let overlap = planned_test_task(
            &store,
            "planned-overlap",
            "2026-11-01T23:30",
            "2026-11-02T00:30",
        );
        let _at_midnight = planned_test_task(
            &store,
            "planned-midnight-end",
            "2026-11-01T23:00",
            "2026-11-02T00:00",
        );
        let _tomorrow = planned_test_task(
            &store,
            "planned-tomorrow",
            "2026-11-03T09:00",
            "2026-11-03T10:00",
        );
        let completed = planned_test_task(
            &store,
            "planned-completed",
            "2026-11-02T08:00",
            "2026-11-02T09:00",
        );
        store
            .set_progress(&completed.id, completed.revision, 100)
            .unwrap();
        let must = planned_test_task(
            &store,
            "planned-must",
            "2026-11-02T08:00",
            "2026-11-02T09:00",
        );
        store.move_to(&must.id, "must", must.revision).unwrap();
        let archived = planned_test_task(
            &store,
            "planned-archived",
            "2026-11-02T08:00",
            "2026-11-02T09:00",
        );
        store.archive(&archived.id, archived.revision).unwrap();
        let prompts = store.planned_prompts("2026-11-02").unwrap();
        assert_eq!(prompts.len(), 2);
        assert_eq!(
            prompts
                .iter()
                .find(|item| item.task_id == task.id)
                .unwrap()
                .block_count,
            2
        );
        assert_eq!(
            prompts
                .iter()
                .find(|item| item.task_id == overlap.id)
                .unwrap()
                .block_count,
            1
        );
        assert_eq!(
            store
                .list()
                .unwrap()
                .iter()
                .find(|item| item.id == task.id)
                .unwrap()
                .pool,
            "todo",
            "reading a prompt must not move the task"
        );
        assert_eq!(
            store.planned_prompts("2026-02-30").unwrap_err().code,
            "VALIDATION"
        );
    }

    #[test]
    fn planned_prompt_decisions_are_atomic_idempotent_and_persistent() {
        let (directory, store, task) = store_with_task();
        let today = local_today().unwrap();
        let tomorrow: String = Connection::open_in_memory()
            .unwrap()
            .query_row("SELECT date(?1, '+1 day')", [&today], |row| row.get(0))
            .unwrap();
        store
            .create_block(
                &task.id,
                &format!("{today}T09:00"),
                &format!("{today}T10:00"),
                "planned-skip-first",
            )
            .unwrap();
        store
            .create_block(
                &task.id,
                &format!("{tomorrow}T09:00"),
                &format!("{tomorrow}T10:00"),
                "planned-skip-next-day",
            )
            .unwrap();
        assert_eq!(
            store
                .resolve_planned_prompt(&task.id, &tomorrow, task.revision, "skip")
                .unwrap_err()
                .code,
            "DATE_CHANGED"
        );
        let skipped = store
            .resolve_planned_prompt(&task.id, &today, task.revision, "skip")
            .unwrap();
        assert_eq!(
            (skipped.pool.as_str(), skipped.revision),
            ("todo", task.revision)
        );
        assert_eq!(
            store
                .resolve_planned_prompt(&task.id, &today, task.revision, "skip")
                .unwrap(),
            skipped
        );
        assert_eq!(
            store
                .resolve_planned_prompt(&task.id, &today, task.revision, "move")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert!(reopened.planned_prompts(&today).unwrap().is_empty());
        assert_eq!(reopened.planned_prompts(&tomorrow).unwrap().len(), 1);

        let moving = planned_test_task(
            &reopened,
            "planned-move",
            &format!("{today}T11:00"),
            &format!("{today}T12:00"),
        );
        let moving = reopened
            .set_progress(&moving.id, moving.revision, 35)
            .unwrap();
        let moved = reopened
            .resolve_planned_prompt(&moving.id, &today, moving.revision, "move")
            .unwrap();
        assert_eq!(
            (moved.pool.as_str(), moved.progress, moved.revision),
            ("today", 35, moving.revision + 1)
        );
        assert_eq!(
            reopened
                .resolve_planned_prompt(&moving.id, &today, moving.revision, "move")
                .unwrap(),
            moved
        );
        assert!(reopened.planned_prompts(&today).unwrap().is_empty());

        let stale = planned_test_task(
            &reopened,
            "planned-stale",
            &format!("{today}T12:00"),
            &format!("{today}T13:00"),
        );
        reopened
            .set_progress(&stale.id, stale.revision, 20)
            .unwrap();
        assert_eq!(
            reopened
                .resolve_planned_prompt(&stale.id, &today, stale.revision, "move")
                .unwrap_err()
                .code,
            "CONFLICT"
        );
        assert!(reopened
            .planned_prompts(&today)
            .unwrap()
            .iter()
            .any(|item| item.task_id == stale.id));
        let block = reopened.list_blocks(&stale.id).unwrap().remove(0);
        reopened.delete_block(&block.id, block.revision).unwrap();
        assert_eq!(
            reopened
                .resolve_planned_prompt(&stale.id, &today, stale.revision + 1, "move")
                .unwrap_err()
                .code,
            "NO_LONGER_ELIGIBLE"
        );
    }

    #[test]
    fn planned_prompt_concurrent_choices_have_one_consistent_result() {
        let (directory, store, task) = store_with_task();
        let today = local_today().unwrap();
        store
            .create_block(
                &task.id,
                &format!("{today}T09:00"),
                &format!("{today}T10:00"),
                "planned-race-block",
            )
            .unwrap();
        let barrier = Arc::new(Barrier::new(3));
        let mut handles = Vec::new();
        for outcome in ["move", "skip"] {
            let store = store.clone();
            let barrier = Arc::clone(&barrier);
            let id = task.id.clone();
            let date = today.clone();
            let revision = task.revision;
            handles.push(thread::spawn(move || {
                barrier.wait();
                (
                    outcome,
                    store.resolve_planned_prompt(&id, &date, revision, outcome),
                )
            }));
        }
        barrier.wait();
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(
            results.iter().filter(|(_, result)| result.is_ok()).count(),
            1
        );
        assert_eq!(
            results
                .iter()
                .filter(|(_, result)| result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.code == "CONFLICT"))
                .count(),
            1
        );
        let winner = results.iter().find(|(_, result)| result.is_ok()).unwrap().0;
        let current = store
            .list()
            .unwrap()
            .into_iter()
            .find(|item| item.id == task.id)
            .unwrap();
        assert_eq!(
            current.pool,
            if winner == "move" { "today" } else { "todo" }
        );
        let connection = Connection::open_with_flags(
            directory.join(DATABASE_FILE_NAME),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let responses: i64 = connection
            .query_row(
                "SELECT count(*) FROM planned_prompt_responses WHERE task_id = ?1",
                [&task.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(responses, 1);
    }

    #[test]
    fn planned_prompt_migrates_v9_without_losing_tasks_or_grants() {
        let directory = isolated_dir();
        let path = directory.join(DATABASE_FILE_NAME);
        let mut connection = Connection::open(&path).unwrap();
        TaskStore::apply_migrations(&mut connection, &MIGRATIONS[..9], 9).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) VALUES ('v9-task', 'v9-key', '升级任务', '', 25, 'todo', 1)", [],
        ).unwrap();
        connection
            .execute("INSERT INTO codex_grants (task_id) VALUES ('v9-task')", [])
            .unwrap();
        drop(connection);
        let store = TaskStore::open_at(&directory).unwrap();
        assert_eq!(user_version(&path), SCHEMA_VERSION);
        assert!(table_exists(&path, "planned_prompt_responses"));
        assert_eq!(store.list().unwrap()[0].progress, 25);
        assert_eq!(store.codex_grants().unwrap(), vec!["v9-task".to_string()]);
    }

    #[test]
    fn delete_note_removes_one_note_and_keeps_conversion_records() {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).unwrap();
        let keep = store.create_note("保留的灵感", "正文").unwrap();
        let remove = store.create_note("要删的灵感", "正文").unwrap();
        let task = store.create("convert-task", "原任务", "描述").unwrap();
        let converted_note = store.convert_task_to_note(&task.id, "d7-key").unwrap();
        assert_eq!(store.list_notes().unwrap().len(), 3);
        assert_eq!(store.delete_note("").unwrap_err().code, "VALIDATION");
        assert_eq!(
            store.delete_note("missing-note").unwrap_err().code,
            "NOT_FOUND"
        );
        assert_eq!(store.list_notes().unwrap().len(), 3);
        store.delete_note(&remove.id).unwrap();
        let notes = store.list_notes().unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().any(|note| note.id == keep.id));
        assert!(notes.iter().any(|note| note.id == converted_note.id));
        assert_eq!(store.delete_note(&remove.id).unwrap_err().code, "NOT_FOUND");
        // Deleting a note never removes the read-only D7 conversion record.
        assert_eq!(store.list_converted().unwrap().len(), 1);
        assert_eq!(store.list_converted().unwrap()[0].id, task.id);
        drop(store);
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert_eq!(reopened.list_notes().unwrap().len(), 2);
        assert_eq!(reopened.list_converted().unwrap().len(), 1);
    }
}
