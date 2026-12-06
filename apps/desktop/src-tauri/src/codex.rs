//! Task-scoped Codex permissions and progress writes.
//!
//! These methods are the data boundary, not an authentication mechanism. The
//! eventual local transport must authenticate the caller before invoking them.
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;

use crate::tasks::{set_progress_in, TaskError, TaskStore};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CodexTask {
    pub id: String,
    pub title: String,
    pub progress: i64,
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CodexUpdate {
    pub task_id: String,
    pub progress: i64,
    pub revision: i64,
    pub changed: bool,
    pub duplicate: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CodexProgressEvent {
    pub task_id: String,
    pub changed_at: String,
    pub previous_progress: i64,
    pub new_progress: i64,
}

fn validate_request_id(request_id: &str) -> Result<(), TaskError> {
    if request_id.is_empty()
        || request_id.len() > 128
        || !request_id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(TaskError::new("VALIDATION", "提交标识无效。"));
    }
    Ok(())
}

fn prune_in(connection: &Connection) -> Result<(), TaskError> {
    for (table, column) in [
        ("codex_progress_events", "changed_at"), ("codex_requests", "created_at"),
    ] {
        let sql = format!("DELETE FROM {table} WHERE {column} < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 days')");
        connection.execute(&sql, [])
            .map_err(|error| TaskError::storage("无法清理 Codex 记录", error))?;
    }
    Ok(())
}

impl TaskStore {
    /// Only called after the user confirms a connection reset.
    pub fn codex_revoke_all(&self) -> Result<(), TaskError> {
        self.with_connection(|connection| {
            connection.execute("DELETE FROM codex_grants", [])
                .map_err(|error| TaskError::storage("无法撤销 Codex 授权", error))?;
            Ok(())
        })
    }

    /// The user explicitly grants or revokes one existing task. Converted
    /// records are read-only, so a new grant cannot be issued for them.
    pub fn codex_set_grant(&self, task_id: &str, grant: bool) -> Result<(), TaskError> {
        if task_id.is_empty() {
            return Err(TaskError::new("VALIDATION", "任务身份无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法开始修改 Codex 授权", error))?;
            let converted: Option<Option<String>> = transaction.query_row(
                "SELECT converted_at FROM tasks WHERE id = ?1", [task_id], |row| row.get(0),
            ).optional().map_err(|error| TaskError::storage("无法读取授权任务", error))?;
            let converted = converted.ok_or_else(|| TaskError::new("NOT_FOUND", "任务已不存在。"))?;
            if grant {
                crate::tasks::ensure_not_trashed(&transaction, task_id)?;
                if converted.is_some() {
                    return Err(TaskError::new("VALIDATION", "只读转换记录不能授权。"));
                }
                transaction.execute(
                    "INSERT OR IGNORE INTO codex_grants (task_id) VALUES (?1)", [task_id],
                ).map_err(|error| TaskError::storage("无法保存 Codex 授权", error))?;
            } else {
                transaction.execute("DELETE FROM codex_grants WHERE task_id = ?1", [task_id])
                    .map_err(|error| TaskError::storage("无法撤销 Codex 授权", error))?;
            }
            transaction.commit().map_err(|error| TaskError::storage("无法提交 Codex 授权", error))
        })
    }

    pub fn codex_grants(&self) -> Result<Vec<String>, TaskError> {
        self.with_connection(|connection| {
            let mut query = connection.prepare(
                "SELECT g.task_id FROM codex_grants g JOIN tasks t ON t.id = g.task_id \
                 WHERE t.converted_at IS NULL ORDER BY g.granted_at, g.task_id",
            ).map_err(|error| TaskError::storage("无法读取 Codex 授权", error))?;
            let rows = query.query_map([], |row| row.get(0))
                .map_err(|error| TaskError::storage("无法读取 Codex 授权", error))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| TaskError::storage("无法读取 Codex 授权", error))
        })
    }

    /// This deliberately excludes descriptions, ungranted tasks and converted
    /// records. An archived task remains eligible when its grant is still valid.
    pub fn codex_tasks(&self) -> Result<Vec<CodexTask>, TaskError> {
        self.with_connection(|connection| {
            let mut query = connection.prepare(
                "SELECT t.id, t.title, t.progress, t.revision FROM tasks t \
                 JOIN codex_grants g ON g.task_id = t.id WHERE t.converted_at IS NULL \
                 ORDER BY t.created_at, t.id",
            ).map_err(|error| TaskError::storage("无法读取获授权任务", error))?;
            let rows = query.query_map([], |row| Ok(CodexTask {
                id: row.get(0)?, title: row.get(1)?, progress: row.get(2)?, revision: row.get(3)?,
            })).map_err(|error| TaskError::storage("无法读取获授权任务", error))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| TaskError::storage("无法读取获授权任务", error))
        })
    }

    /// Authorize, check idempotency and revision, update, and record the
    /// outcome under one write transaction. Grant is checked even on a replay,
    /// so revocation prevents an old request from disclosing a result.
    pub fn codex_update_progress(
        &self, task_id: &str, expected_revision: i64, progress: i64, request_id: &str,
    ) -> Result<CodexUpdate, TaskError> {
        validate_request_id(request_id)?;
        if task_id.is_empty() || expected_revision < 1 || !(0..=100).contains(&progress) {
            return Err(TaskError::new("VALIDATION", "任务、版本或进度无效。"));
        }
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法开始 Codex 进度更新", error))?;
            let current: Option<(i64, i64)> = transaction.query_row(
                "SELECT t.progress, t.revision FROM tasks t JOIN codex_grants g ON g.task_id = t.id \
                 WHERE t.id = ?1 AND t.converted_at IS NULL",
                [task_id], |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(|error| TaskError::storage("无法核对 Codex 授权", error))?;
            let (old_progress, _) = current.ok_or_else(|| {
                TaskError::new("FORBIDDEN", "任务不存在或未授权 Codex 更新。")
            })?;
            // An update must not add records when the retention cleanup fails.
            prune_in(&transaction)?;
            let prior: Option<(String, i64, i64, i64, i64)> = transaction.query_row(
                "SELECT task_id, expected_revision, requested_progress, result_revision, result_progress \
                 FROM codex_requests WHERE request_id = ?1",
                [request_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            ).optional().map_err(|error| TaskError::storage("无法核对 Codex 提交标识", error))?;
            if let Some((prior_task, prior_revision, prior_progress, result_revision, result_progress)) = prior {
                if prior_task != task_id || prior_revision != expected_revision || prior_progress != progress {
                    return Err(TaskError::new("TOKEN_CONFLICT", "提交标识已用于其他操作。"));
                }
                transaction.commit().map_err(|error| TaskError::storage("无法结束 Codex 提交检查", error))?;
                return Ok(CodexUpdate {
                    task_id: task_id.to_owned(), progress: result_progress, revision: result_revision,
                    changed: result_revision != expected_revision, duplicate: true,
                });
            }
            let (updated_task, changed) = set_progress_in(&transaction, task_id, expected_revision, progress)?;
            let next_revision = updated_task.revision;
            if changed {
                transaction.execute(
                    "INSERT INTO codex_progress_events (task_id, previous_progress, new_progress) VALUES (?1, ?2, ?3)",
                    params![task_id, old_progress, progress],
                ).map_err(|error| TaskError::storage("无法记录 Codex 进度", error))?;
            }
            transaction.execute(
                "INSERT INTO codex_requests (request_id, task_id, expected_revision, requested_progress, result_revision, result_progress) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![request_id, task_id, expected_revision, progress, next_revision, progress],
            ).map_err(|error| TaskError::storage("无法记录 Codex 提交结果", error))?;
            transaction.commit().map_err(|error| TaskError::storage("无法提交 Codex 进度", error))?;
            Ok(CodexUpdate {
                task_id: task_id.to_owned(), progress, revision: next_revision, changed, duplicate: false,
            })
        })
    }

    pub fn codex_progress_events(&self) -> Result<Vec<CodexProgressEvent>, TaskError> {
        self.with_connection(|connection| {
            let mut query = connection.prepare(
                "SELECT task_id, changed_at, previous_progress, new_progress FROM codex_progress_events \
                 WHERE changed_at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 days') ORDER BY id DESC",
            ).map_err(|error| TaskError::storage("无法读取 Codex 进度记录", error))?;
            let rows = query.query_map([], |row| Ok(CodexProgressEvent {
                task_id: row.get(0)?, changed_at: row.get(1)?, previous_progress: row.get(2)?, new_progress: row.get(3)?,
            })).map_err(|error| TaskError::storage("无法读取 Codex 进度记录", error))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| TaskError::storage("无法读取 Codex 进度记录", error))
        })
    }

    /// Idempotency facts use the same 90-day horizon as the visible history.
    pub fn codex_prune(&self) -> Result<(), TaskError> {
        self.with_connection(|connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| TaskError::storage("无法清理 Codex 记录", error))?;
            prune_in(&transaction)?;
            transaction.commit().map_err(|error| TaskError::storage("无法提交 Codex 记录清理", error))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, path::PathBuf, sync::{Arc, Barrier}, thread, time::{SystemTime, UNIX_EPOCH}};

    fn isolated_directory() -> PathBuf {
        let parent = PathBuf::from(env::var_os("EP09_TEST_DIR").expect("isolated EP09_TEST_DIR is required"));
        assert!(parent.is_absolute() && parent.is_dir());
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let directory = parent.join(format!("codex-{}-{nonce}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        directory
    }

    fn isolated_store() -> (PathBuf, TaskStore) {
        let directory = isolated_directory();
        let store = TaskStore::open_at(&directory).unwrap();
        (directory, store)
    }

    #[test]
    fn task_grant_replay_conflict_and_revocation() {
        let (_directory, store) = isolated_store();
        let first = store.create("create-first", "first", "private description").unwrap();
        let second = store.create("create-second", "second", "other").unwrap();
        assert!(store.codex_tasks().unwrap().is_empty());
        assert_eq!(store.codex_update_progress(&first.id, 1, 40, "request-1").unwrap_err().code, "FORBIDDEN");
        store.codex_set_grant(&first.id, true).unwrap();
        assert_eq!(store.codex_tasks().unwrap(), vec![CodexTask {
            id: first.id.clone(), title: "first".into(), progress: 0, revision: 1,
        }]);
        assert_eq!(store.codex_update_progress(&second.id, 1, 40, "request-2").unwrap_err().code, "FORBIDDEN");
        let updated = store.codex_update_progress(&first.id, 1, 40, "request-1").unwrap();
        assert!(updated.changed && !updated.duplicate);
        assert_eq!((updated.progress, updated.revision), (40, 2));
        let replay = store.codex_update_progress(&first.id, 1, 40, "request-1").unwrap();
        assert!(replay.changed && replay.duplicate);
        assert_eq!(store.codex_progress_events().unwrap().len(), 1);
        assert_eq!(store.codex_update_progress(&first.id, 1, 50, "request-1").unwrap_err().code, "TOKEN_CONFLICT");
        assert_eq!(store.codex_update_progress(&first.id, 1, 50, "request-3").unwrap_err().code, "CONFLICT");
        assert_eq!(store.codex_update_progress(&first.id, 2, 101, "request-4").unwrap_err().code, "VALIDATION");
        store.codex_set_grant(&first.id, false).unwrap();
        assert_eq!(store.codex_update_progress(&first.id, 1, 40, "request-1").unwrap_err().code, "FORBIDDEN");
        assert!(store.codex_tasks().unwrap().is_empty());
        assert_eq!(store.list().unwrap().into_iter().find(|task| task.id == first.id).unwrap().progress, 40);
    }

    #[test]
    fn archive_keeps_grant_but_conversion_disables_it() {
        let (_directory, store) = isolated_store();
        let archived = store.create("create-archived", "archived", "").unwrap();
        store.codex_set_grant(&archived.id, true).unwrap();
        let archived = store.archive(&archived.id, archived.revision).unwrap();
        let result = store.codex_update_progress(&archived.id, archived.revision, 100, "archive-update").unwrap();
        assert_eq!(result.progress, 100);

        let converted = store.create("create-converted", "converted", "").unwrap();
        store.codex_set_grant(&converted.id, true).unwrap();
        store.convert_task_to_note(&converted.id, "convert-request").unwrap();
        assert!(!store.codex_tasks().unwrap().iter().any(|task| task.id == converted.id));
        assert_eq!(store.codex_update_progress(&converted.id, converted.revision, 50, "converted-update").unwrap_err().code, "FORBIDDEN");
        assert_eq!(store.codex_set_grant(&converted.id, true).unwrap_err().code, "VALIDATION");
    }

    #[test]
    fn competing_updates_do_not_overwrite() {
        let (_directory, store) = isolated_store();
        let task = store.create("create-race", "race", "").unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        let barrier = Arc::new(Barrier::new(3));
        let workers: Vec<_> = [30, 70].into_iter().map(|value| {
            let store = store.clone();
            let id = task.id.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                store.codex_update_progress(&id, 1, value, &format!("race-{value}"))
            })
        }).collect();
        barrier.wait();
        let results: Vec<_> = workers.into_iter().map(|worker| worker.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| matches!(result, Err(error) if error.code == "CONFLICT")).count(), 1);
        assert_eq!(store.codex_progress_events().unwrap().len(), 1);
    }

    #[test]
    fn restore_invalidates_grants_without_touching_failed_restore() {
        let (directory, store) = isolated_store();
        let task = store.create("create-restore", "restore", "").unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        let backup = directory.join("backup.sqlite3");
        crate::backup::create_backup(&directory, &backup).unwrap();
        let invalid = directory.join("invalid.sqlite3");
        fs::write(&invalid, b"invalid").unwrap();
        assert!(crate::backup::restore_backup(&directory, &invalid).is_err());
        assert_eq!(store.codex_grants().unwrap(), vec![task.id.clone()]);
        // The source is structurally valid for legacy backup inspection but
        // cannot be prepared safely for Codex. Failure must precede the swap.
        let missing_grants = directory.join("missing-grants.sqlite3");
        fs::copy(&backup, &missing_grants).unwrap();
        let bad_connection = rusqlite::Connection::open(&missing_grants).unwrap();
        bad_connection.execute_batch("DROP TABLE codex_grants").unwrap();
        bad_connection.close().unwrap();
        assert!(crate::backup::restore_backup(&directory, &missing_grants).is_err());
        assert_eq!(store.codex_grants().unwrap(), vec![task.id.clone()]);
        crate::backup::restore_backup(&directory, &backup).unwrap();
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert!(reopened.codex_grants().unwrap().is_empty());
        assert_eq!(reopened.codex_update_progress(&task.id, 1, 50, "restored-request").unwrap_err().code, "FORBIDDEN");
        assert_eq!(reopened.list().unwrap()[0].title, "restore");
    }

    #[test]
    fn old_records_are_pruned_without_touching_recent_ones() {
        let (_directory, store) = isolated_store();
        let task = store.create("create-retention", "retention", "").unwrap();
        store.with_connection(|connection| {
            connection.execute(
                "INSERT INTO codex_progress_events (task_id, changed_at, previous_progress, new_progress) \
                 VALUES (?1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-91 days'), 0, 10), \
                        (?1, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-89 days'), 10, 20)",
                [&task.id],
            ).unwrap();
            Ok(())
        }).unwrap();
        assert_eq!(store.codex_progress_events().unwrap().len(), 1);
        store.codex_prune().unwrap();
        store.with_connection(|connection| {
            let count: i64 = connection.query_row("SELECT count(*) FROM codex_progress_events", [], |row| row.get(0)).unwrap();
            assert_eq!(count, 1);
            Ok(())
        }).unwrap();
    }

    #[test]
    fn version_eight_upgrades_without_granting_existing_tasks() {
        let directory = isolated_directory();
        let connection = rusqlite::Connection::open(directory.join("tasks.sqlite3")).unwrap();
        for migration in [
            include_str!("../migrations/001-task-content.sql"),
            include_str!("../migrations/002-archive.sql"),
            include_str!("../migrations/003-notes.sql"),
            include_str!("../migrations/004-settlement.sql"),
            include_str!("../migrations/005-schedule.sql"),
            include_str!("../migrations/006-block-key.sql"),
            include_str!("../migrations/007-deadline.sql"),
            include_str!("../migrations/008-reminders.sql"),
        ] { connection.execute_batch(migration).unwrap(); }
        connection.execute_batch(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool) VALUES ('existing-v8', 'create-v8', 'existing', 'keep', 0, 'todo');
             INSERT INTO task_history (task_id, revision, kind, title, description) VALUES ('existing-v8', 1, 'created', 'existing', 'keep');",
        ).unwrap();
        assert_eq!(connection.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 8);
        connection.close().unwrap();
        let upgraded = TaskStore::open_at(&directory).unwrap();
        let tasks = upgraded.list().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!((&*tasks[0].id, &*tasks[0].title, &*tasks[0].description, tasks[0].progress), ("existing-v8", "existing", "keep", 0));
        assert!(upgraded.codex_grants().unwrap().is_empty());
        assert!(upgraded.codex_progress_events().unwrap().is_empty());
    }
}
