//! Read-only Beijing-day learning and task summaries. Markdown export writes
//! separate files only; reports never settle or edit tasks.
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, SecondsFormat, Utc};
use rusqlite::{params, Connection};
use serde::Serialize;

use crate::tasks::{validate_settlement_date, TaskError, TaskStore};

const DAY_MS: i64 = 86_400_000;
const GOAL_MS: i64 = 8 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReviewPeriod {
    Day,
    Week,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewDay {
    pub date: String,
    pub total_ms: i64,
    pub sessions: i64,
    pub goal_met: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewLearning {
    pub total_ms: i64,
    pub average_ms: i64,
    pub goal_days: i64,
    pub session_count: i64,
    pub longest_ms: i64,
    pub days: Vec<ReviewDay>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewTask {
    pub task_id: String,
    pub title: String,
    pub previous_progress: i64,
    pub new_progress: i64,
    pub changed_at: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReturnWarning {
    pub task_id: String,
    pub title: String,
    pub progress: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewReport {
    pub period: ReviewPeriod,
    pub date: String,
    pub start_date: String,
    pub end_date: String,
    pub is_today: bool,
    pub learning: ReviewLearning,
    pub completed_tasks: Vec<ReviewTask>,
    pub progressed_tasks: Vec<ReviewTask>,
    pub return_warnings: Vec<ReturnWarning>,
    pub markdown: String,
}

fn parse_date(date: &str) -> Result<NaiveDate, TaskError> {
    validate_settlement_date(date)?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| TaskError::new("VALIDATION", "请输入有效的北京时间日期。"))
}

fn beijing_midnight(date: NaiveDate) -> Result<i64, TaskError> {
    date.and_hms_opt(0, 0, 0)
        .and_then(|midnight| {
            midnight
                .and_local_timezone(FixedOffset::east_opt(8 * 3600)?)
                .single()
        })
        .map(|midnight| midnight.timestamp_millis())
        .ok_or_else(|| TaskError::new("VALIDATION", "无法计算该北京时间日期。"))
}

fn bounds(
    date: &str,
    period: &str,
) -> Result<(ReviewPeriod, NaiveDate, NaiveDate, i64, i64), TaskError> {
    let date = parse_date(date)?;
    let period = match period {
        "day" => ReviewPeriod::Day,
        "week" => ReviewPeriod::Week,
        _ => return Err(TaskError::new("VALIDATION", "复盘视图只能选择每日或每周。")),
    };
    let start = if period == ReviewPeriod::Week {
        date.checked_sub_days(Days::new(date.weekday().num_days_from_monday() as u64))
            .ok_or_else(|| TaskError::new("VALIDATION", "该周超出支持的日期范围。"))?
    } else {
        date
    };
    let day_count = if period == ReviewPeriod::Week { 7 } else { 1 };
    let after = start
        .checked_add_days(Days::new(day_count))
        .ok_or_else(|| TaskError::new("VALIDATION", "该复盘区间超出支持的日期范围。"))?;
    let end = after
        .pred_opt()
        .ok_or_else(|| TaskError::new("VALIDATION", "无效的复盘区间。"))?;
    Ok((
        period,
        start,
        end,
        beijing_midnight(start)?,
        beijing_midnight(after)?,
    ))
}

fn learning(
    connection: &Connection,
    start: NaiveDate,
    start_ms: i64,
    end_ms: i64,
) -> Result<ReviewLearning, TaskError> {
    let count = (end_ms - start_ms) / DAY_MS;
    let mut days = (0..count)
        .map(|offset| ReviewDay {
            date: start
                .checked_add_days(Days::new(offset as u64))
                .expect("bounded review date")
                .format("%Y-%m-%d")
                .to_string(),
            total_ms: 0,
            sessions: 0,
            goal_met: false,
        })
        .collect::<Vec<_>>();
    let (session_count, longest_ms) = {
        let mut statement = connection
            .prepare(
                "SELECT started_at_ms, ended_at_ms FROM study_sessions \
             WHERE mode = 'stopwatch' AND started_at_ms < ?2 AND ended_at_ms > ?1 \
             ORDER BY started_at_ms, id",
            )
            .map_err(|error| TaskError::storage("无法读取复盘学习记录", error))?;
        let rows = statement
            .query_map(params![start_ms, end_ms], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| TaskError::storage("无法读取复盘学习记录", error))?;
        let mut session_count = 0;
        let mut longest_ms = 0;
        for row in rows {
            let (session_start, session_end) =
                row.map_err(|error| TaskError::storage("无法读取复盘学习记录", error))?;
            let clipped = session_end.min(end_ms) - session_start.max(start_ms);
            if clipped <= 0 {
                continue;
            }
            session_count += 1;
            longest_ms = longest_ms.max(clipped);
            for (index, day) in days.iter_mut().enumerate() {
                let day_start = start_ms + index as i64 * DAY_MS;
                let overlap = session_end.min(day_start + DAY_MS) - session_start.max(day_start);
                if overlap > 0 {
                    day.total_ms += overlap;
                    day.sessions += 1;
                }
            }
        }
        (session_count, longest_ms)
    };
    for day in &mut days {
        day.goal_met = day.total_ms >= GOAL_MS;
    }
    let total_ms = days.iter().map(|day| day.total_ms).sum::<i64>();
    Ok(ReviewLearning {
        total_ms,
        average_ms: total_ms / count,
        goal_days: days.iter().filter(|day| day.goal_met).count() as i64,
        session_count,
        longest_ms,
        days,
    })
}

fn task_changes(
    connection: &Connection,
    start_ms: i64,
    end_ms: i64,
) -> Result<(Vec<ReviewTask>, Vec<ReviewTask>), TaskError> {
    let timestamp = |ms| {
        DateTime::<Utc>::from_timestamp_millis(ms)
            .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true))
            .ok_or_else(|| TaskError::new("VALIDATION", "复盘日期超出支持范围。"))
    };
    let start = timestamp(start_ms)?;
    let end = timestamp(end_ms)?;
    {
        let mut statement = connection.prepare(
            "SELECT e.task_id, e.task_title, e.previous_progress, e.new_progress, e.changed_at, \
                    t.title, t.archived_at IS NULL AND t.converted_at IS NULL \
                    AND NOT EXISTS(SELECT 1 FROM task_trash x WHERE x.task_id=t.id) \
             FROM task_progress_events e JOIN tasks t ON t.id = e.task_id \
             WHERE julianday(e.changed_at) >= julianday(?1) AND julianday(e.changed_at) < julianday(?2) \
             ORDER BY julianday(e.changed_at), e.id",
        ).map_err(|error| TaskError::storage("无法读取复盘任务进度", error))?;
        let rows = statement
            .query_map(params![start, end], |row| {
                Ok((
                    ReviewTask {
                        task_id: row.get(0)?,
                        title: row.get(1)?,
                        previous_progress: row.get(2)?,
                        new_progress: row.get(3)?,
                        changed_at: row.get(4)?,
                    },
                    row.get::<_, String>(5)?,
                    row.get::<_, bool>(6)?,
                ))
            })
            .map_err(|error| TaskError::storage("无法读取复盘任务进度", error))?;
        let mut completed = BTreeMap::new();
        let mut progressed: BTreeMap<String, (ReviewTask, bool)> = BTreeMap::new();
        for row in rows {
            let (event, current_title, active) =
                row.map_err(|error| TaskError::storage("无法读取复盘任务进度", error))?;
            if event.new_progress == 100 && event.previous_progress < 100 {
                completed.insert(event.task_id.clone(), event.clone());
            }
            if active {
                let increased = event.new_progress > event.previous_progress;
                if let Some((summary, advanced)) = progressed.get_mut(&event.task_id) {
                    summary.new_progress = event.new_progress;
                    summary.changed_at = event.changed_at;
                    summary.title = current_title;
                    *advanced |= increased;
                } else {
                    let mut summary = event;
                    summary.title = current_title;
                    progressed.insert(summary.task_id.clone(), (summary, increased));
                }
            }
        }
        let mut completed = completed.into_values().collect::<Vec<_>>();
        let mut progressed = progressed
            .into_values()
            .filter_map(|(summary, advanced)| advanced.then_some(summary))
            .collect::<Vec<_>>();
        let order = |left: &ReviewTask, right: &ReviewTask| {
            right
                .changed_at
                .cmp(&left.changed_at)
                .then_with(|| left.task_id.cmp(&right.task_id))
        };
        completed.sort_by(order);
        progressed.sort_by(order);
        Ok((completed, progressed))
    }
}

pub(crate) fn review(
    store: &TaskStore,
    date: &str,
    period: &str,
) -> Result<ReviewReport, TaskError> {
    let today = Utc::now()
        .with_timezone(&FixedOffset::east_opt(8 * 3600).expect("UTC+8"))
        .format("%Y-%m-%d")
        .to_string();
    review_for_today(store, date, period, &today)
}

fn review_for_today(
    store: &TaskStore,
    date: &str,
    period: &str,
    today: &str,
) -> Result<ReviewReport, TaskError> {
    let (period, start, end, start_ms, end_ms) = bounds(date, period)?;
    parse_date(today)?;
    if date > today {
        return Err(TaskError::new(
            "VALIDATION",
            "只能查看今天或更早的北京日期。",
        ));
    }
    store.with_connection(|connection| {
        connection
            .pragma_update(None, "query_only", true)
            .map_err(|error| TaskError::storage("无法设置复盘只读汇总", error))?;
        let transaction = connection
            .transaction()
            .map_err(|error| TaskError::storage("无法开始复盘只读汇总", error))?;
        let learning = learning(&transaction, start, start_ms, end_ms)?;
        let (completed_tasks, progressed_tasks) = task_changes(&transaction, start_ms, end_ms)?;
        let is_today = period == ReviewPeriod::Day && date == today;
        let return_warnings = if is_today {
            let next = parse_date(today)?
                .succ_opt()
                .ok_or_else(|| TaskError::new("VALIDATION", "日期超出支持范围。"))?;
            TaskStore::settlement_preview_in(&transaction, &next.format("%Y-%m-%d").to_string())?
                .into_iter()
                .map(|task| ReturnWarning {
                    task_id: task.id,
                    title: task.title,
                    progress: task.progress,
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut report = ReviewReport {
            period,
            date: date.to_string(),
            start_date: start.format("%Y-%m-%d").to_string(),
            end_date: end.format("%Y-%m-%d").to_string(),
            is_today,
            learning,
            completed_tasks,
            progressed_tasks,
            return_warnings,
            markdown: String::new(),
        };
        report.markdown = markdown(&report);
        transaction
            .rollback()
            .map_err(|error| TaskError::storage("无法结束复盘只读汇总", error))?;
        Ok(report)
    })
}

/// Exports stay alongside this instance's database, including portable instances.
pub(crate) fn exports_directory(data_directory: &Path) -> Result<PathBuf, TaskError> {
    if !data_directory.is_absolute() || !data_directory.is_dir() {
        return Err(TaskError::new(
            "VALIDATION",
            "当前数据目录不可用，无法导出复盘。",
        ));
    }
    let root = fs::canonicalize(data_directory)
        .map_err(|error| TaskError::storage("无法访问当前数据目录", error))?;
    let directory = root.join("exports");
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(TaskError::storage("无法创建复盘导出目录", error)),
    }
    let resolved = fs::canonicalize(&directory)
        .map_err(|error| TaskError::storage("无法访问复盘导出目录", error))?;
    if resolved != directory || !resolved.is_dir() {
        return Err(TaskError::new(
            "VALIDATION",
            "exports 必须是当前数据目录中的普通文件夹。",
        ));
    }
    Ok(resolved)
}

pub(crate) fn export_review(
    store: &TaskStore,
    data_directory: &Path,
    date: &str,
    period: &str,
) -> Result<PathBuf, TaskError> {
    let report = review(store, date, period)?;
    let directory = exports_directory(data_directory)?;
    write_markdown(&directory, &report)
}

fn write_markdown(directory: &Path, report: &ReviewReport) -> Result<PathBuf, TaskError> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| TaskError::storage("无法生成复盘导出文件名", error))?
        .as_nanos();
    let label = if report.period == ReviewPeriod::Day {
        "daily"
    } else {
        "weekly"
    };
    for attempt in 0..100 {
        let path = directory.join(format!(
            "review-{label}-{}-{}-{stamp}-{attempt}.md",
            report.start_date,
            std::process::id()
        ));
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(TaskError::storage("无法创建复盘导出文件", error)),
        };
        let result = file
            .write_all(report.markdown.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        if let Err(error) = result {
            let _ = fs::remove_file(&path);
            return Err(TaskError::storage("复盘导出未完成，请重试", error));
        }
        return Ok(path);
    }
    Err(TaskError::new(
        "STORAGE",
        "无法生成新的复盘文件名，请稍后重试。",
    ))
}

fn duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn escape_markdown(text: &str) -> String {
    text.chars()
        .flat_map(|character| match character {
            '\n' | '\r' => vec![' '],
            '\\' | '`' | '*' | '_' | '[' | ']' | '#' | '|' | '<' | '>' => vec!['\\', character],
            other if other.is_control() => vec![' '],
            other => vec![other],
        })
        .collect()
}

fn markdown(report: &ReviewReport) -> String {
    let title = if report.period == ReviewPeriod::Day {
        "每日复盘"
    } else {
        "每周周报"
    };
    let mut output = format!("# {title}｜{}{}\n\n北京时间（UTC+8）；只读汇总，不会提前执行跨日结算。\n\n## 学习执行\n\n- 累计学习：{}\n- 日均学习：{}\n- 8 小时达标：{} 天\n- 有效专注：{} 次\n- 单次最长（本期部分）：{}\n\n", report.start_date, if report.start_date == report.end_date { String::new() } else { format!(" 至 {}", report.end_date) }, duration(report.learning.total_ms), duration(report.learning.average_ms), report.learning.goal_days, report.learning.session_count, duration(report.learning.longest_ms));
    if report.period == ReviewPeriod::Day {
        output.push_str(&format!(
            "- 当日 8 小时目标达成度：{:.1}%\n\n",
            report.learning.total_ms as f64 / GOAL_MS as f64 * 100.0
        ));
    }
    output.push_str("| 北京日期 | 学习时长 | 8 小时目标 |\n| --- | ---: | --- |\n");
    for day in &report.learning.days {
        output.push_str(&format!(
            "| {} | {} | {} |\n",
            day.date,
            duration(day.total_ms),
            if day.goal_met {
                "已达成"
            } else {
                "未达成"
            }
        ));
    }
    output.push_str(&format!(
        "\n## 已完成任务（{} 项，去重）\n\n",
        report.completed_tasks.len()
    ));
    if report.completed_tasks.is_empty() {
        output.push_str("- 本期没有已记录的完成事件。\n");
    }
    for task in &report.completed_tasks {
        output.push_str(&format!(
            "- {}：{}% → 100%\n",
            escape_markdown(&task.title),
            task.previous_progress
        ));
    }
    output.push_str("\n## 活跃任务推进\n\n");
    if report.progressed_tasks.is_empty() {
        output.push_str("- 本期没有已记录的活跃任务推进。\n");
    }
    for task in &report.progressed_tasks {
        output.push_str(&format!(
            "- {}：{}% → {}%\n",
            escape_markdown(&task.title),
            task.previous_progress,
            task.new_progress
        ));
    }
    if report.is_today {
        output.push_str("\n## 跨日回流预警\n\n若今晚未完成且未补排明日及以后时段，以下任务明日结算时将自动回流至待办：\n\n");
        if report.return_warnings.is_empty() {
            output.push_str("- 当前没有符合回流条件的任务。\n");
        }
        for task in &report.return_warnings {
            output.push_str(&format!(
                "- {}（{}%）\n",
                escape_markdown(&task.title),
                task.progress
            ));
        }
    }
    output.push_str("\n> 学习时长仅包含正计时记录，倒计时只是休息闹钟。任务推进基于已记录的进度变化；旧版本未记录的变化无法补回。\n");
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn isolated_pair() -> (PathBuf, TaskStore) {
        let parent =
            PathBuf::from(env::var_os("EP09_TEST_DIR").expect("isolated EP09_TEST_DIR required"));
        assert!(parent.is_absolute() && parent.is_dir());
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = parent.join(format!("review-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let store = TaskStore::open_at(&path).unwrap();
        (path, store)
    }

    fn isolated_store() -> TaskStore {
        isolated_pair().1
    }

    fn timestamp(value: &str) -> i64 {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp_millis()
    }

    fn session(store: &TaskStore, id: &str, start: &str, end: &str, countdown: bool) {
        store.with_connection(|connection| {
            connection.execute(
                "INSERT INTO study_sessions (id, mode, target_seconds, started_at_ms, ended_at_ms, completed) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                params![id, if countdown { "countdown" } else { "stopwatch" }, if countdown { Some(60) } else { None }, timestamp(start), timestamp(end)],
            ).map_err(|error| TaskError::storage("写入隔离学习样本失败", error))?;
            Ok(())
        }).unwrap();
    }

    fn event(store: &TaskStore, task_id: &str, title: &str, previous: i64, new: i64, time: &str) {
        store.with_connection(|connection| {
            connection.execute(
                "INSERT INTO task_progress_events (task_id, task_title, previous_progress, new_progress, changed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![task_id, title, previous, new, time],
            ).map_err(|error| TaskError::storage("写入隔离进度样本失败", error))?;
            Ok(())
        }).unwrap();
    }

    #[test]
    fn daily_review_slices_beijing_midnight_excludes_countdowns_and_groups_progress() {
        let store = isolated_store();
        session(
            &store,
            "crosses",
            "2026-11-19T23:30:00+08:00",
            "2026-11-20T00:20:00+08:00",
            false,
        );
        session(
            &store,
            "full-day-goal",
            "2026-11-20T08:00:00+08:00",
            "2026-11-20T16:00:00+08:00",
            false,
        );
        session(
            &store,
            "old-alarm",
            "2026-11-20T10:00:00+08:00",
            "2026-11-20T10:01:00+08:00",
            true,
        );
        let done = store.create("review-done", "完成任务", "").unwrap();
        let advancing = store.create("review-advancing", "推进任务", "").unwrap();
        let archived = store.create("review-archived", "已归档", "").unwrap();
        event(
            &store,
            &done.id,
            "完成任务",
            40,
            100,
            "2026-11-19T16:00:00.000Z",
        );
        event(
            &store,
            &done.id,
            "完成任务",
            100,
            50,
            "2026-11-20T01:00:00.000Z",
        );
        event(
            &store,
            &done.id,
            "完成任务",
            50,
            100,
            "2026-11-20T02:00:00.000Z",
        );
        event(
            &store,
            &advancing.id,
            "推进任务",
            20,
            40,
            "2026-11-20T03:00:00.000Z",
        );
        event(
            &store,
            &advancing.id,
            "推进任务",
            40,
            60,
            "2026-11-20T04:00:00.000Z",
        );
        event(
            &store,
            &archived.id,
            "已归档",
            10,
            30,
            "2026-11-20T05:00:00.000Z",
        );
        store.archive(&archived.id, archived.revision).unwrap();
        let report = review_for_today(&store, "2026-11-20", "day", "2026-11-21").unwrap();
        assert_eq!(report.learning.total_ms, 8 * 3_600_000 + 20 * 60_000);
        assert_eq!(report.learning.session_count, 2);
        assert_eq!(report.learning.longest_ms, 8 * 3_600_000);
        assert_eq!(report.learning.goal_days, 1);
        assert_eq!(report.completed_tasks.len(), 1);
        assert_eq!(report.completed_tasks[0].task_id, done.id);
        let advancing = report
            .progressed_tasks
            .iter()
            .find(|task| task.task_id == advancing.id)
            .unwrap();
        assert_eq!(
            (advancing.previous_progress, advancing.new_progress),
            (20, 60)
        );
        assert!(!report
            .progressed_tasks
            .iter()
            .any(|task| task.task_id == archived.id));
        assert!(report.return_warnings.is_empty());
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(json["learning"]["sessionCount"], 2);
        assert_eq!(json["period"], "day");
    }

    #[test]
    fn weekly_review_uses_monday_to_sunday_and_exact_seven_day_average() {
        let store = isolated_store();
        for day in 16..=22 {
            session(
                &store,
                &format!("day-{day}"),
                &format!("2026-11-{day}T09:00:00+08:00"),
                &format!("2026-11-{day}T11:00:00+08:00"),
                false,
            );
        }
        session(
            &store,
            "crosses-monday",
            "2026-11-15T23:00:00+08:00",
            "2026-11-16T01:00:00+08:00",
            false,
        );
        session(
            &store,
            "goal-monday",
            "2026-11-16T11:00:00+08:00",
            "2026-11-16T19:00:00+08:00",
            false,
        );
        let report = review_for_today(&store, "2026-11-22", "week", "2026-11-22").unwrap();
        assert_eq!(
            (report.start_date.as_str(), report.end_date.as_str()),
            ("2026-11-16", "2026-11-22")
        );
        assert_eq!(report.learning.days.len(), 7);
        assert_eq!(report.learning.total_ms, 23 * 3_600_000);
        assert_eq!(report.learning.average_ms, 23 * 3_600_000 / 7);
        assert_eq!(report.learning.goal_days, 1);
        assert_eq!(report.learning.session_count, 9);
        assert_eq!(report.learning.days[0].total_ms, 11 * 3_600_000);
        assert!(!report.is_today);
        assert!(report.return_warnings.is_empty());
    }

    #[test]
    fn today_warnings_share_the_formal_settlement_preview_and_never_settle() {
        let store = isolated_store();
        let expired = store.create("review-expired", "当天到期排期", "").unwrap();
        let expired = store
            .move_to(&expired.id, "today", expired.revision)
            .unwrap();
        store
            .create_block(
                &expired.id,
                "2026-06-10T09:00",
                "2026-06-10T10:00",
                "review-expired-block",
            )
            .unwrap();
        let future = store.create("review-future", "未来还有排期", "").unwrap();
        let future = store.move_to(&future.id, "today", future.revision).unwrap();
        store
            .create_block(
                &future.id,
                "2026-06-12T09:00",
                "2026-06-12T10:00",
                "review-future-block",
            )
            .unwrap();
        let untimed = store.create("review-untimed", "无排期", "").unwrap();
        store
            .move_to(&untimed.id, "today", untimed.revision)
            .unwrap();
        store.settle("2026-06-10").unwrap();
        let before = store.list().unwrap();
        let preview = store.settlement_preview("2026-06-11").unwrap();
        let report = review_for_today(&store, "2026-06-10", "day", "2026-06-10").unwrap();
        assert_eq!(
            report
                .return_warnings
                .iter()
                .map(|task| &task.task_id)
                .collect::<Vec<_>>(),
            preview.iter().map(|task| &task.id).collect::<Vec<_>>()
        );
        assert_eq!(report.return_warnings.len(), 1);
        assert_eq!(report.return_warnings[0].task_id, expired.id);
        assert_eq!(store.list().unwrap(), before);
        assert!(review_for_today(&store, "2026-06-09", "day", "2026-06-10")
            .unwrap()
            .return_warnings
            .is_empty());
        assert_eq!(
            store.settle("2026-06-11").unwrap().moved,
            preview.len() as i64
        );
        let after = store.list().unwrap();
        assert_eq!(
            after
                .iter()
                .find(|task| task.id == expired.id)
                .unwrap()
                .pool,
            "todo"
        );
        assert_eq!(
            after.iter().find(|task| task.id == future.id).unwrap().pool,
            "today"
        );
    }

    #[test]
    fn review_markdown_escapes_titles_explains_history_and_validates_dates() {
        let store = isolated_store();
        let task = store
            .create("review-markdown", "标题 [含链接]|*", "")
            .unwrap();
        event(
            &store,
            &task.id,
            &task.title,
            20,
            100,
            "2026-11-20T02:00:00.000Z",
        );
        let report = review_for_today(&store, "2026-11-20", "day", "2026-11-20").unwrap();
        assert!(report.markdown.starts_with("# 每日复盘｜2026-11-20"));
        assert!(report.markdown.contains("标题 \\[含链接\\]\\|\\*"));
        assert!(report.markdown.contains("20% → 100%"));
        assert!(report.markdown.contains("倒计时只是休息闹钟"));
        assert!(report.markdown.contains("旧版本未记录的变化无法补回"));
        assert!(report.markdown.contains("跨日回流预警"));
        assert_eq!(
            review(&store, "2026-02-29", "day").unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            review(&store, "2026-11-20", "month").unwrap_err().code,
            "VALIDATION"
        );
    }

    #[test]
    fn warnings_are_read_only_and_match_formal_baseline_expiry_and_clock_rollback() {
        let (directory, store) = isolated_pair();
        let mut expected = Vec::new();
        for (id, end_day) in [
            ("expired", "2026-06-09"),
            ("today", "2026-06-10"),
            ("future", "2026-06-12"),
            ("done", "2026-06-10"),
            ("archived", "2026-06-10"),
            ("converted", "2026-06-10"),
            ("trashed", "2026-06-10"),
        ] {
            let task = store.create(id, id, "").unwrap();
            let task = store.move_to(&task.id, "today", task.revision).unwrap();
            store
                .create_block(
                    &task.id,
                    &format!("{end_day}T09:00"),
                    &format!("{end_day}T10:00"),
                    &format!("block-{id}"),
                )
                .unwrap();
            match id {
                "done" => {
                    store.set_progress(&task.id, task.revision, 100).unwrap();
                }
                "archived" => {
                    store.archive(&task.id, task.revision).unwrap();
                }
                "converted" => {
                    store
                        .convert_task_to_note(&task.id, "note-converted")
                        .unwrap();
                }
                "trashed" => {
                    store.trash(&task.id, task.revision).unwrap();
                }
                "expired" | "today" => expected.push(task.id),
                _ => {}
            }
        }
        let untimed = store.create("untimed", "没有排期仍留今日", "").unwrap();
        store
            .move_to(&untimed.id, "today", untimed.revision)
            .unwrap();
        let cross = store.create("cross", "跨明日仍有排期", "").unwrap();
        store.move_to(&cross.id, "today", cross.revision).unwrap();
        store
            .create_block(
                &cross.id,
                "2026-06-10T23:00",
                "2026-06-11T02:00",
                "cross-block",
            )
            .unwrap();
        assert!(review_for_today(&store, "2026-06-10", "day", "2026-06-10")
            .unwrap()
            .return_warnings
            .is_empty());
        assert_eq!(store.settle("2026-06-10").unwrap().outcome, "baseline");
        let database = directory.join(crate::tasks::DATABASE_FILE_NAME);
        let before = fs::read(&database).unwrap();
        let mut warnings = review_for_today(&store, "2026-06-10", "day", "2026-06-10")
            .unwrap()
            .return_warnings
            .into_iter()
            .map(|task| task.task_id)
            .collect::<Vec<_>>();
        warnings.sort();
        expected.sort();
        assert_eq!(warnings, expected);
        assert!(review_for_today(&store, "2026-06-09", "day", "2026-06-10")
            .unwrap()
            .return_warnings
            .is_empty());
        assert!(review_for_today(&store, "2026-06-10", "week", "2026-06-10")
            .unwrap()
            .return_warnings
            .is_empty());
        assert_eq!(
            fs::read(&database).unwrap(),
            before,
            "reports must preserve all database bytes including history and watermark"
        );
        assert_eq!(
            store.settle("2026-06-11").unwrap().moved,
            expected.len() as i64
        );
        for id in expected {
            assert_eq!(
                store
                    .list()
                    .unwrap()
                    .iter()
                    .find(|task| task.id == id)
                    .unwrap()
                    .pool,
                "todo"
            );
        }
        assert!(store.settlement_preview("2026-06-11").unwrap().is_empty());
        assert!(review_for_today(&store, "2026-06-10", "day", "2026-06-10")
            .unwrap()
            .return_warnings
            .is_empty());
    }

    #[test]
    fn real_progress_operations_generate_daily_and_weekly_review_history() {
        let store = isolated_store();
        let task = store.create("real-progress", "正式进度操作", "").unwrap();
        let task = store.set_progress(&task.id, task.revision, 20).unwrap();
        let task = store.set_progress(&task.id, task.revision, 60).unwrap();
        store.set_progress(&task.id, task.revision, 100).unwrap();
        store.with_connection(|connection| {
            connection.execute("UPDATE task_progress_events SET changed_at=CASE WHEN new_progress=20 THEN '2026-11-19T15:59:59.999Z' ELSE '2026-11-20T02:00:00.000Z' END", [])
                .map_err(|error| TaskError::storage("固定隔离操作样本日期", error))?;
            Ok(())
        }).unwrap();
        let report = review_for_today(&store, "2026-11-20", "day", "2026-11-21").unwrap();
        assert_eq!(report.completed_tasks.len(), 1);
        assert_eq!(report.completed_tasks[0].previous_progress, 60);
        assert_eq!(
            (
                report.progressed_tasks[0].previous_progress,
                report.progressed_tasks[0].new_progress
            ),
            (20, 100)
        );
        assert_eq!(
            review_for_today(&store, "2026-11-20", "week", "2026-11-21")
                .unwrap()
                .completed_tasks
                .len(),
            1
        );
    }

    #[test]
    fn review_preserves_millisecond_midnight_edges_and_cross_year_week() {
        let store = isolated_store();
        session(
            &store,
            "before",
            "2026-11-19T23:00:00+08:00",
            "2026-11-20T00:00:00+08:00",
            false,
        );
        session(
            &store,
            "edge",
            "2026-11-19T23:59:59.125+08:00",
            "2026-11-20T00:00:01.775+08:00",
            false,
        );
        session(
            &store,
            "after",
            "2026-11-21T00:00:00+08:00",
            "2026-11-21T01:00:00+08:00",
            false,
        );
        let report = review_for_today(&store, "2026-11-20", "day", "2026-11-21").unwrap();
        assert_eq!(
            (
                report.learning.total_ms,
                report.learning.longest_ms,
                report.learning.session_count
            ),
            (1775, 1775, 1)
        );
        let week = review_for_today(&store, "2026-01-01", "week", "2026-11-21").unwrap();
        assert_eq!(
            (week.start_date.as_str(), week.end_date.as_str()),
            ("2025-12-29", "2026-01-04")
        );
        assert_eq!(week.learning.days.len(), 7);
        assert_eq!(
            review_for_today(&store, "2026-11-22", "day", "2026-11-21")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
    }

    #[test]
    fn offline_exports_preserve_database_and_prior_files_and_handle_unwritable_target() {
        let (directory, store) = isolated_pair();
        let report = review(&store, "2026-11-19", "day").unwrap();
        let database = directory.join(crate::tasks::DATABASE_FILE_NAME);
        let before = fs::read(&database).unwrap();
        let first = export_review(&store, &directory, "2026-11-19", "day").unwrap();
        let second = export_review(&store, &directory, "2026-11-19", "day").unwrap();
        assert!(first.is_absolute());
        assert_ne!(first, second);
        assert_eq!(
            first.parent().unwrap(),
            exports_directory(&directory).unwrap()
        );
        assert_eq!(fs::read_to_string(&first).unwrap(), report.markdown);
        assert_eq!(fs::read_to_string(&second).unwrap(), report.markdown);
        let weekly = export_review(&store, &directory, "2026-11-19", "week").unwrap();
        assert!(fs::read_to_string(weekly)
            .unwrap()
            .starts_with("# 每周周报｜2026-11-16 至 2026-11-22"));
        assert_eq!(fs::read(&database).unwrap(), before);
        let (blocked, blocked_store) = isolated_pair();
        fs::write(blocked.join("exports"), "保留的用户文件").unwrap();
        assert_eq!(
            export_review(&blocked_store, &blocked, "2026-11-19", "day")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
        assert_eq!(
            fs::read_to_string(blocked.join("exports")).unwrap(),
            "保留的用户文件"
        );
        assert_eq!(fs::read_dir(&blocked).unwrap().count(), 2);
        assert_eq!(
            export_review(&store, &directory, "../outside", "day")
                .unwrap_err()
                .code,
            "VALIDATION"
        );
    }
}
