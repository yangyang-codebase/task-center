//! Resolve local schedule times without guessing through DST gaps or folds.
//! A saved start is a local wall time; the saved duration is elapsed minutes.

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use serde::Serialize;

use crate::tasks::TaskError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstantChoice {
    pub timestamp: i64,
    pub offset_seconds: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Candidates {
    Unavailable,
    Unique(InstantChoice),
    Repeated(InstantChoice, InstantChoice),
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalTimeChoice {
    pub occurrence: Option<&'static str>,
    pub offset_seconds: i32,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalTimeInspection {
    pub zone: String,
    pub kind: &'static str,
    pub choices: Vec<LocalTimeChoice>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ScheduleProjection {
    pub end_at: String,
    pub end_occurrence: Option<&'static str>,
    pub elapsed_minutes: i64,
}

fn parse_local(value: &str) -> Result<NaiveDateTime, TaskError> {
    let bytes = value.as_bytes();
    if bytes.len() != 16
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes
            .iter()
            .enumerate()
            .any(|(i, b)| !matches!(i, 4 | 7 | 10 | 13) && !b.is_ascii_digit())
    {
        return Err(TaskError::new(
            "VALIDATION",
            "时间格式应为 YYYY-MM-DDTHH:MM。",
        ));
    }
    NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M")
        .map_err(|_| TaskError::new("VALIDATION", "日期或时间无效，请重新填写。"))
}

fn choice<Tz: TimeZone>(value: DateTime<Tz>) -> InstantChoice {
    InstantChoice {
        timestamp: value.timestamp(),
        offset_seconds: value.offset().fix().local_minus_utc(),
    }
}

pub fn candidates_in<Tz: TimeZone>(zone: &Tz, value: &str) -> Result<Candidates, TaskError> {
    let local = parse_local(value)?;
    Ok(match zone.from_local_datetime(&local) {
        LocalResult::None => Candidates::Unavailable,
        LocalResult::Single(value) => Candidates::Unique(choice(value)),
        LocalResult::Ambiguous(first, second) => {
            Candidates::Repeated(choice(first), choice(second))
        }
    })
}

pub fn resolve_in<Tz: TimeZone>(
    zone: &Tz,
    value: &str,
    occurrence: Option<&str>,
) -> Result<InstantChoice, TaskError> {
    if occurrence.is_some_and(|value| !matches!(value, "first" | "second")) {
        return Err(TaskError::new(
            "VALIDATION",
            "重复时间只能选择第一次或第二次。",
        ));
    }
    match candidates_in(zone, value)? {
        Candidates::Unavailable => Err(TaskError::new(
            "TIME_UNAVAILABLE",
            "这个本地时间不存在，或系统时区信息不可用；请调整时间或检查系统时区。",
        )),
        Candidates::Unique(value) if occurrence.is_none() => Ok(value),
        Candidates::Unique(_) => Err(TaskError::new(
            "VALIDATION",
            "这个时间没有重复，请重新确认时间。",
        )),
        Candidates::Repeated(first, second) => match occurrence {
            Some("first") => Ok(first),
            Some("second") => Ok(second),
            _ => Err(TaskError::new(
                "TIME_AMBIGUOUS",
                "这个本地时间出现两次，请选择第一次或第二次。",
            )),
        },
    }
}

pub fn elapsed_in<Tz: TimeZone>(
    zone: &Tz,
    start: &str,
    end: &str,
    start_occurrence: Option<&str>,
    end_occurrence: Option<&str>,
) -> Result<i64, TaskError> {
    let first = resolve_in(zone, start, start_occurrence)?;
    let last = resolve_in(zone, end, end_occurrence)?;
    let seconds = last
        .timestamp
        .checked_sub(first.timestamp)
        .ok_or_else(|| TaskError::new("VALIDATION", "安排时长超出支持范围。"))?;
    if seconds <= 0 || seconds > 7 * 24 * 60 * 60 || seconds % 60 != 0 {
        return Err(TaskError::new(
            "VALIDATION",
            "结束时间必须晚于开始时间，实际时长不能超过 7 天。",
        ));
    }
    Ok(seconds / 60)
}

pub fn project_in<Tz: TimeZone>(
    zone: &Tz,
    start: &str,
    occurrence: Option<&str>,
    elapsed_minutes: i64,
) -> Result<ScheduleProjection, TaskError> {
    if !(1..=10_080).contains(&elapsed_minutes) {
        return Err(TaskError::new(
            "VALIDATION",
            "实际时长必须在 1 分钟到 7 天之间。",
        ));
    }
    let start = resolve_in(zone, start, occurrence)?;
    let timestamp = start
        .timestamp
        .checked_add(elapsed_minutes * 60)
        .ok_or_else(|| TaskError::new("VALIDATION", "安排结束时间超出支持范围。"))?;
    let utc = DateTime::<Utc>::from_timestamp(timestamp, 0)
        .ok_or_else(|| TaskError::new("VALIDATION", "安排结束时间超出支持范围。"))?;
    // `chrono::Local` can panic if Windows fails its UTC-to-zone lookup. Treat
    // that as an unresolved time instead of taking down the desktop process.
    let end_at = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        utc.with_timezone(zone)
            .naive_local()
            .format("%Y-%m-%dT%H:%M")
            .to_string()
    }))
    .map_err(|_| TaskError::new("TIME_UNAVAILABLE", "无法可靠计算结束时间，请检查系统时区。"))?;
    let end_occurrence = match candidates_in(zone, &end_at)? {
        Candidates::Unique(value) if value.timestamp == timestamp => None,
        Candidates::Repeated(first, _) if first.timestamp == timestamp => Some("first"),
        Candidates::Repeated(_, second) if second.timestamp == timestamp => Some("second"),
        _ => {
            return Err(TaskError::new(
                "TIME_UNAVAILABLE",
                "无法可靠计算结束时间，请检查系统时区。",
            ))
        }
    };
    Ok(ScheduleProjection {
        end_at,
        end_occurrence,
        elapsed_minutes,
    })
}

#[cfg(windows)]
pub fn current_zone_key() -> Result<String, TaskError> {
    use windows_sys::Win32::System::Time::{
        GetDynamicTimeZoneInformation, DYNAMIC_TIME_ZONE_INFORMATION, TIME_ZONE_ID_INVALID,
    };
    let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
    if unsafe { GetDynamicTimeZoneInformation(&mut info) } == TIME_ZONE_ID_INVALID {
        return Err(TaskError::new(
            "TIME_ZONE_UNAVAILABLE",
            "无法读取当前系统时区，请检查 Windows 时区设置。",
        ));
    }
    let end = info
        .TimeZoneKeyName
        .iter()
        .position(|item| *item == 0)
        .unwrap_or(info.TimeZoneKeyName.len());
    let key = String::from_utf16_lossy(&info.TimeZoneKeyName[..end]);
    if key.is_empty() {
        return Err(TaskError::new(
            "TIME_ZONE_UNAVAILABLE",
            "无法识别当前系统时区，请检查 Windows 时区设置。",
        ));
    }
    Ok(format!(
        "{}|{}|{}|{}|{}",
        key,
        info.DynamicDaylightTimeDisabled as u8,
        info.Bias,
        info.StandardBias,
        info.DaylightBias
    ))
}

#[cfg(not(windows))]
pub fn current_zone_key() -> Result<String, TaskError> {
    Err(TaskError::new(
        "TIME_ZONE_UNAVAILABLE",
        "当前平台尚不支持本地时区验证。",
    ))
}

pub fn inspect_local(value: &str) -> Result<LocalTimeInspection, TaskError> {
    let zone = current_zone_key()?;
    let (kind, choices) = match candidates_in(&Local, value)? {
        Candidates::Unavailable => ("unavailable", vec![]),
        Candidates::Unique(value) => (
            "unique",
            vec![LocalTimeChoice {
                occurrence: None,
                offset_seconds: value.offset_seconds,
                timestamp: value.timestamp,
            }],
        ),
        Candidates::Repeated(first, second) => (
            "repeated",
            vec![
                LocalTimeChoice {
                    occurrence: Some("first"),
                    offset_seconds: first.offset_seconds,
                    timestamp: first.timestamp,
                },
                LocalTimeChoice {
                    occurrence: Some("second"),
                    offset_seconds: second.offset_seconds,
                    timestamp: second.timestamp,
                },
            ],
        ),
    };
    if current_zone_key()? != zone {
        return Err(TaskError::new(
            "TIME_ZONE_CHANGED",
            "系统时区已变化，请重新确认安排。",
        ));
    }
    Ok(LocalTimeInspection {
        zone,
        kind,
        choices,
    })
}

pub fn preview_local(
    start: &str,
    occurrence: Option<&str>,
    elapsed_minutes: i64,
    expected_zone: &str,
) -> Result<ScheduleProjection, TaskError> {
    if current_zone_key()? != expected_zone {
        return Err(TaskError::new(
            "TIME_ZONE_CHANGED",
            "系统时区已变化，请重新确认安排。",
        ));
    }
    let result = project_in(&Local, start, occurrence, elapsed_minutes)?;
    if current_zone_key()? != expected_zone {
        return Err(TaskError::new(
            "TIME_ZONE_CHANGED",
            "系统时区已变化，请重新确认安排。",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn local_time_fixed_zone_keeps_wall_start_and_elapsed_duration() {
        let zone = FixedOffset::east_opt(8 * 3600).unwrap();
        assert_eq!(
            project_in(&zone, "2026-03-08T01:00", None, 120)
                .unwrap()
                .end_at,
            "2026-03-08T03:00"
        );
        assert_eq!(
            elapsed_in(&zone, "2026-03-08T01:00", "2026-03-08T03:00", None, None).unwrap(),
            120
        );
        assert_eq!(
            resolve_in(&zone, "2026-02-30T09:00", None)
                .unwrap_err()
                .code,
            "VALIDATION"
        );
    }

    #[test]
    fn local_time_eastern_gap_fold_and_actual_duration() {
        let key = current_zone_key().unwrap();
        if !key.starts_with("Eastern Standard Time|") {
            eprintln!("LOCAL_TIME_EASTERN_SKIPPED current_zone={key}");
            return;
        }
        assert_eq!(
            resolve_in(&Local, "2026-03-08T02:30", None)
                .unwrap_err()
                .code,
            "TIME_UNAVAILABLE"
        );
        assert_eq!(
            resolve_in(&Local, "2026-11-01T01:30", None)
                .unwrap_err()
                .code,
            "TIME_AMBIGUOUS"
        );
        let first = resolve_in(&Local, "2026-11-01T01:30", Some("first")).unwrap();
        let second = resolve_in(&Local, "2026-11-01T01:30", Some("second")).unwrap();
        assert_eq!(second.timestamp - first.timestamp, 3600);
        assert_eq!(
            elapsed_in(
                &Local,
                "2026-11-01T01:30",
                "2026-11-01T01:30",
                Some("first"),
                Some("second")
            )
            .unwrap(),
            60
        );
        assert_eq!(
            project_in(&Local, "2026-03-08T01:00", None, 120)
                .unwrap()
                .end_at,
            "2026-03-08T04:00"
        );
        let repeat_end = project_in(&Local, "2026-11-01T01:30", Some("first"), 60).unwrap();
        assert_eq!(
            (repeat_end.end_at.as_str(), repeat_end.end_occurrence),
            ("2026-11-01T01:30", Some("second"))
        );
        let new_zone = FixedOffset::east_opt(8 * 3600).unwrap();
        assert_eq!(
            project_in(&new_zone, "2026-03-08T01:00", None, 120)
                .unwrap()
                .end_at,
            "2026-03-08T03:00"
        );
    }
}
