//! F7 backup and restore.
//!
//! A backup is a plain SQLite file: `VACUUM INTO` writes a consistent snapshot of
//! the whole task database, so the user can open it with any SQLite tool and the
//! application can restore it by putting it back in place. Nothing about the
//! backup depends on a format of our own.
//!
//! Restore is a point-in-time replacement, never a merge. The current database is
//! copied to `tasks.pre-restore-<stamp>.sqlite3` first, the chosen file is staged
//! inside the data directory and re-checked, and only then swapped in; a failure
//! leaves the current database in place. The module also owns the in-process gate
//! that keeps store operations off a database while its file is being replaced.

use std::{
    fmt::Display,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use crate::tasks::{
    is_reparse_point, TaskError, APPLICATION_ID, DATABASE_FILE_NAME, SCHEMA_VERSION,
};

/// Oldest `user_version` a released build could have left behind. A backup of any
/// version between this and `SCHEMA_VERSION` is accepted; restoring an older one
/// leaves a file the start-up migration upgrades in place.
pub(crate) const OLDEST_SUPPORTED_VERSION: i64 = 1;
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const BUSY_TIMEOUT: Duration = Duration::from_secs(3);
/// Staging name used while a restore is being prepared. It lives in the data
/// directory so the final rename stays on one volume and is atomic.
const INCOMING_FILE_NAME: &str = "tasks.incoming.sqlite3";
/// Holds the replaced database for the few instructions between the two renames.
const OUTGOING_FILE_NAME: &str = "tasks.outgoing.sqlite3";
const SAFETY_COPY_PREFIX: &str = "tasks.pre-restore-";
/// A SQLite database cannot be smaller than one 512-byte page; anything under this
/// is not worth opening. It is a cheap pre-filter, not the real validation.
const MINIMUM_DATABASE_BYTES: u64 = 100;

/// The database file whose file-swapping restore is currently running. Tracking the
/// database instead of a single global flag keeps unrelated databases independent
/// (the tests each use their own directory), while `OPERATIONS` still guarantees
/// that no rename happens under an open connection.
static RESTORING: RwLock<Vec<PathBuf>> = RwLock::new(Vec::new());
/// Read for the duration of every store operation, written for the duration of a
/// restore. Rust's `RwLock` on Windows is writer-preferring, so a restore that is
/// waiting keeps later operations out instead of starving.
static OPERATIONS: RwLock<()> = RwLock::new(());

#[derive(Debug, Serialize)]
pub struct BackupSummary {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
    pub schema_version: i64,
}

#[derive(Debug, Serialize)]
pub struct BackupInspection {
    pub path: String,
    pub bytes: u64,
    pub application_id: i64,
    pub schema_version: i64,
    pub tasks: i64,
    pub archived: i64,
    pub notes: i64,
    pub history: i64,
    pub quick_check: String,
}

#[derive(Debug, Serialize)]
pub struct RestoreReport {
    pub path: String,
    /// The version of the restored file. An older backup keeps its own version
    /// here; the next `TaskStore::open_at` migrates it in place.
    pub schema_version: i64,
    pub tasks: i64,
    pub archived: i64,
    pub notes: i64,
    pub safety_copy_path: String,
    /// The replaced database carries older `revision` values than the interface
    /// last saw, so the window must reload (or the application restart) before it
    /// writes again. Reads already work: the store is reopened after the swap.
    pub restart_required: bool,
}

/// What a validated database file contains. `bytes` comes from the filesystem so
/// the caller can report the size even before the database is opened.
struct Inspected {
    bytes: u64,
    application_id: i64,
    schema_version: i64,
    tasks: i64,
    archived: i64,
    notes: i64,
    history: i64,
    study_sessions: i64,
    active_stopwatch: i64,
    quick_check: String,
}

/// Held by every store operation. Dropping it releases the read lock.
pub(crate) struct OperationGuard {
    _lock: RwLockReadGuard<'static, ()>,
}

/// Held by a running restore. Dropping it unregisters the database and only then
/// releases the write lock, so a waiting operation never sees the file mid-swap.
struct RestoreGuard {
    database: PathBuf,
    _lock: RwLockWriteGuard<'static, ()>,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        {
            let mut restoring = RESTORING
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            restoring.retain(|path| *path != self.database);
        }
    }
}

fn restore_in_progress() -> TaskError {
    TaskError::new("RESTORE_IN_PROGRESS", "正在恢复数据，请稍候再试。")
}

fn validation(message: impl Into<String>) -> TaskError {
    TaskError::new("VALIDATION", message)
}

fn not_database(detail: impl Display) -> TaskError {
    TaskError::new(
        "BACKUP_NOT_DATABASE",
        format!("这不是任务中心的备份文件：{detail}"),
    )
}

fn corrupt(detail: impl Display) -> TaskError {
    TaskError::new(
        "BACKUP_CORRUPT",
        format!("备份文件已损坏，无法使用：{detail}"),
    )
}

fn foreign() -> TaskError {
    TaskError::new("BACKUP_FOREIGN", "这不是本应用的备份文件（应用标识不符）。")
}

fn schema_newer(version: i64) -> TaskError {
    TaskError::new(
        "BACKUP_SCHEMA_NEWER",
        format!("备份来自更新版本的应用（数据版本 {version}），请先升级应用。"),
    )
}

fn schema_older(version: i64) -> TaskError {
    TaskError::new(
        "BACKUP_SCHEMA_OLDER",
        format!("备份来自更早版本（数据版本 {version}），需要先迁移。"),
    )
}

fn write_failed(context: impl Display, error: impl Display) -> TaskError {
    TaskError::new("BACKUP_WRITE_FAILED", format!("{context}：{error}"))
}

/// Maps a `rusqlite` failure at a place where the file should already be a task
/// database. "not a database" is the distinctive "this file is not SQLite" answer;
/// everything else (malformed image, truncated pages, unreadable file) is damage.
fn classify(context: &str, error: rusqlite::Error) -> TaskError {
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    if lower.contains("not a database") {
        not_database(context)
    } else if lower.contains("database is locked") || lower.contains("database is busy") {
        TaskError::new("BACKUP_BUSY", "数据正忙，请稍后重试。")
    } else {
        corrupt(format!("{context}：{text}"))
    }
}

/// The identity used to compare two paths that both end in the database file name.
/// The parent is canonicalized (so `..`, a junction or a different separator shape
/// cannot hide the same database) but the file name is kept as is, because during a
/// restore the file itself may be renamed and therefore cannot be canonicalized.
fn database_identity(path: &Path) -> Option<PathBuf> {
    let parent = fs::canonicalize(path.parent()?).ok()?;
    Some(parent.join(path.file_name()?))
}

fn same_database(left: &Path, right: &Path) -> bool {
    match (database_identity(left), database_identity(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn is_restoring(database: &Path) -> bool {
    let restoring = RESTORING
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    restoring.iter().any(|path| path == database)
}

/// Called by every store operation before it touches the database. The check is
/// repeated after the read lock is taken: a restore may have registered itself
/// while this call waited for an earlier operation to finish.
pub(crate) fn acquire_operation(database: &Path) -> Result<OperationGuard, TaskError> {
    let identity = database_identity(database).unwrap_or_else(|| database.to_path_buf());
    if is_restoring(&identity) {
        return Err(restore_in_progress());
    }
    let lock = OPERATIONS
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    if is_restoring(&identity) {
        return Err(restore_in_progress());
    }
    Ok(OperationGuard { _lock: lock })
}

fn begin_restore(database: &Path) -> Result<RestoreGuard, TaskError> {
    let identity = database_identity(database).unwrap_or_else(|| database.to_path_buf());
    {
        let mut restoring = RESTORING
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if restoring.iter().any(|path| *path == identity) {
            return Err(restore_in_progress());
        }
        restoring.push(identity.clone());
    }
    let lock = OPERATIONS
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    Ok(RestoreGuard {
        database: identity,
        _lock: lock,
    })
}

fn ensure_data_directory(directory: &Path) -> Result<PathBuf, TaskError> {
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(TaskError::new(
            "STORAGE",
            "任务数据目录必须是已存在的绝对路径。",
        ));
    }
    fs::canonicalize(directory).map_err(|error| TaskError::storage("无法访问任务数据目录", error))
}

/// Requires an existing, absolute, ordinary file (no directory, no reparse point).
fn ensure_regular_file(path: &Path) -> Result<fs::Metadata, TaskError> {
    if path.as_os_str().is_empty() {
        return Err(validation("备份文件路径不能为空。"));
    }
    if !path.is_absolute() {
        return Err(validation("备份文件路径必须是绝对路径。"));
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(validation("备份文件不存在。"));
        }
        Err(error) => return Err(validation(format!("无法读取备份文件信息：{error}"))),
    };
    if is_reparse_point(&metadata) || !metadata.is_file() {
        return Err(validation("备份路径不是普通文件。"));
    }
    Ok(metadata)
}

fn check_header(path: &Path) -> Result<(), TaskError> {
    let mut header = [0_u8; 16];
    let mut file =
        fs::File::open(path).map_err(|error| corrupt(format!("无法读取文件：{error}")))?;
    file.read_exact(&mut header)
        .map_err(|_| not_database("不足 16 字节，文件头不是 SQLite 格式。"))?;
    if &header != SQLITE_HEADER {
        return Err(not_database("文件头不是 SQLite 格式。"));
    }
    Ok(())
}

fn read_pragma(connection: &Connection, name: &str) -> Result<i64, TaskError> {
    connection
        .pragma_query_value(None, name, |row| row.get(0))
        .map_err(|error| classify("无法读取数据库标识", error))
}

fn count_rows(connection: &Connection, sql: &str) -> Result<i64, TaskError> {
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(|error| classify("无法统计备份内容", error))
}

fn has_table(connection: &Connection, table: &str) -> Result<bool, TaskError> {
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .map_err(|error| classify("无法读取数据库结构", error))?;
    Ok(count == 1)
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool, TaskError> {
    let found = {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|error| classify("无法读取数据库结构", error))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| classify("无法读取数据库结构", error))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| classify("无法读取数据库结构", error))?
    };
    Ok(found.iter().any(|name| name == column))
}

/// Opens a file read-only. `inspect` must never write, create or repair anything,
/// so this is the only open mode the validation path uses.
fn open_read_only(path: &Path) -> Result<Connection, TaskError> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| classify("无法打开备份文件", error))?;
    connection
        .busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| TaskError::storage("无法设置数据库等待时间", error))?;
    Ok(connection)
}

/// Validates a database file without writing to it: SQLite header, application id,
/// data version, `quick_check`, then the three content counts.
fn inspect_file(path: &Path) -> Result<Inspected, TaskError> {
    let metadata = ensure_regular_file(path)?;
    if metadata.len() < MINIMUM_DATABASE_BYTES {
        return Err(not_database("文件太小，不是 SQLite 数据库。"));
    }
    check_header(path)?;
    let connection = open_read_only(path)?;
    let inspection = inspect_connection(&connection, metadata.len());
    let closed = connection
        .close()
        .map_err(|(_, error)| TaskError::storage("无法关闭备份检查连接", error));
    match (inspection, closed) {
        (Err(error), _) | (Ok(_), Err(error)) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
    }
}

fn inspect_connection(connection: &Connection, bytes: u64) -> Result<Inspected, TaskError> {
    let application_id = read_pragma(connection, "application_id")?;
    if application_id != APPLICATION_ID {
        return Err(foreign());
    }
    let schema_version = read_pragma(connection, "user_version")?;
    if schema_version > SCHEMA_VERSION {
        return Err(schema_newer(schema_version));
    }
    if schema_version < OLDEST_SUPPORTED_VERSION {
        return Err(schema_older(schema_version));
    }
    let quick_check: String = connection
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(|error| classify("无法校验备份完整性", error))?;
    if quick_check != "ok" {
        return Err(corrupt(format!("完整性检查未通过（{quick_check}）。")));
    }
    if !has_table(connection, "tasks")? || !has_table(connection, "task_history")? {
        return Err(corrupt("缺少任务数据表。"));
    }
    let tasks = count_rows(connection, "SELECT count(*) FROM tasks")?;
    // `archived_at` arrived in v2 and the notes table in v3, so an older backup that
    // is otherwise valid simply has nothing archived and no notes.
    let archived = if schema_version >= 12 {
        count_rows(connection, "SELECT count(*) FROM tasks WHERE archived_at IS NOT NULL AND id NOT IN (SELECT task_id FROM task_trash)")?
    } else if has_column(connection, "tasks", "archived_at")? {
        count_rows(
            connection,
            "SELECT count(*) FROM tasks WHERE archived_at IS NOT NULL",
        )?
    } else {
        0
    };
    let notes = if has_table(connection, "notes")? {
        count_rows(connection, "SELECT count(*) FROM notes")?
    } else {
        0
    };
    let history = count_rows(connection, "SELECT count(*) FROM task_history")?;
    let study_sessions = if schema_version >= 13 {
        if !has_table(connection, "study_sessions")? {
            return Err(corrupt("缺少专注记录数据表。"));
        }
        connection.prepare(
            "SELECT id, mode, target_seconds, started_at_ms, ended_at_ms, completed FROM study_sessions",
        ).map_err(|error| classify("无法读取专注记录数据结构", error))?;
        count_rows(connection, "SELECT count(*) FROM study_sessions")?
    } else {
        0
    };
    let active_stopwatch = if schema_version >= 14 {
        if !has_table(connection, "active_study_stopwatch")?
            || !has_column(connection, "study_sessions", "source")?
            || !has_column(connection, "study_sessions", "note")?
        {
            return Err(corrupt("缺少 V1.1 学习计时数据结构。"));
        }
        connection.prepare(
            "SELECT id, session_id, started_at_ms, last_heartbeat_ms FROM active_study_stopwatch",
        ).map_err(|error| classify("无法读取正在运行的正计时结构", error))?;
        count_rows(connection, "SELECT count(*) FROM active_study_stopwatch")?
    } else {
        0
    };
    Ok(Inspected {
        bytes,
        application_id,
        schema_version,
        tasks,
        archived,
        notes,
        history,
        study_sessions,
        active_stopwatch,
        quick_check,
    })
}

pub fn inspect_backup(path: &Path) -> Result<BackupInspection, TaskError> {
    let inspected = inspect_file(path)?;
    Ok(BackupInspection {
        path: path.to_string_lossy().into_owned(),
        bytes: inspected.bytes,
        application_id: inspected.application_id,
        schema_version: inspected.schema_version,
        tasks: inspected.tasks,
        archived: inspected.archived,
        notes: inspected.notes,
        history: inspected.history,
        quick_check: inspected.quick_check,
    })
}

/// Rejects a destination the backup must not write to. Everything here is a
/// `VALIDATION` answer because the user can simply pick another file name.
fn resolve_destination(destination: &Path, live: &Path) -> Result<(), TaskError> {
    if destination.as_os_str().is_empty() {
        return Err(validation("备份目标路径不能为空。"));
    }
    if !destination.is_absolute() {
        return Err(validation("备份目标路径必须是绝对路径。"));
    }
    if same_database(destination, live) {
        return Err(validation("备份目标不能是当前任务数据库本身。"));
    }
    let Some(parent) = destination.parent() else {
        return Err(validation("备份目标路径没有父目录。"));
    };
    if !parent.is_dir() {
        return Err(validation("备份目标目录不存在。"));
    }
    // `VACUUM INTO` writes into an existing empty file, so the existence check has
    // to happen here rather than being left to SQLite.
    if destination.exists() {
        return Err(validation("该位置已存在同名文件，未覆盖；请换一个文件名。"));
    }
    Ok(())
}

/// `VACUUM INTO` a fresh file. The source is opened read-only: the snapshot is
/// produced by the SQL statement, never by copying pages out of a live file.
fn vacuum_into(source: &Path, destination: &Path) -> Result<(), TaskError> {
    let connection = open_read_only(source)?;
    let target = destination.to_string_lossy().into_owned();
    let result = connection
        .execute("VACUUM INTO ?1", [target.as_str()])
        .map_err(|error| classify("无法写入备份文件", error));
    let closed = connection
        .close()
        .map_err(|(_, error)| TaskError::storage("无法关闭备份源连接", error));
    result.and(closed)
}

fn file_size(path: &Path) -> Result<u64, TaskError> {
    fs::metadata(path)
        .map(|metadata| metadata.len())
        .map_err(|error| write_failed("无法读取备份文件大小", error))
}

/// A path for the interface to show and to hand back later. The data directory is
/// kept canonical internally, which on Windows means the `\\?\` prefix; it is a
/// valid path either way, but it is noise in a message the user reads.
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => text,
    }
}

fn file_sha256(path: &Path) -> Result<String, TaskError> {
    let bytes = fs::read(path).map_err(|error| write_failed("无法读取备份文件内容", error))?;
    Ok(sha256_hex(&bytes))
}

fn remove_if_exists(path: &Path) -> Result<(), TaskError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(write_failed(
            format!("无法清理临时文件 {}", path.display()),
            error,
        )),
    }
}

/// Snapshots the current database. The destination is never overwritten and the
/// snapshot itself is re-validated before it is reported as a usable backup: a
/// half-written file would otherwise look like a backup until the day it is needed.
pub fn create_backup(directory: &Path, destination: &Path) -> Result<BackupSummary, TaskError> {
    let directory = ensure_data_directory(directory)?;
    let live = directory.join(DATABASE_FILE_NAME);
    resolve_destination(destination, &live)?;
    let _operation = acquire_operation(&live)?;
    if !live.is_file() {
        return Err(TaskError::new(
            "STORAGE",
            "当前任务数据库不存在，无法备份。",
        ));
    }
    // The source must be a healthy task database; a damaged one has no consistent
    // snapshot to offer, and the honest answer is to point at restore instead.
    inspect_file(&live).map_err(|error| {
        TaskError::new(
            "STORAGE",
            format!("当前任务数据库不可用，未创建备份：{}", error.message),
        )
    })?;
    if let Err(error) = vacuum_into(&live, destination) {
        // Another process may have created the destination between the existence
        // check and the statement. Report that as the validation problem it is, and
        // never delete a file this run did not create.
        if destination.exists() {
            return Err(validation("该位置已存在同名文件，未覆盖；请换一个文件名。"));
        }
        return Err(error);
    }
    let produced = (|| {
        let bytes = file_size(destination)?;
        let sha256 = file_sha256(destination)?;
        let snapshot = inspect_file(destination)?;
        Ok(BackupSummary {
            path: destination.to_string_lossy().into_owned(),
            bytes,
            sha256,
            schema_version: snapshot.schema_version,
        })
    })();
    if produced.is_err() {
        // The file exists because this run created it; never leave something at the
        // destination that looks like a backup until the day it is needed.
        let _ = fs::remove_file(destination);
    }
    produced
}

fn local_timestamp() -> Result<String, TaskError> {
    let connection = Connection::open_in_memory()
        .map_err(|error| TaskError::storage("无法读取本地时间", error))?;
    let stamp: String = connection
        .query_row(
            "SELECT strftime('%Y%m%d-%H%M%S', 'now', 'localtime')",
            [],
            |row| row.get(0),
        )
        .map_err(|error| TaskError::storage("无法读取本地时间", error))?;
    connection.close().ok();
    Ok(stamp)
}

/// The mandatory protection copy taken before every restore. It is produced the
/// same way as a manual backup - `VACUUM INTO`, so it is consistent - and it is
/// never rotated away or overwritten: a second restore in the same second gets a
/// `-2` suffix instead.
/// Only a database that cannot be read at all may be copied byte for byte: a restore is
/// the way out of that state. Busy and I/O failures must keep the original behaviour and
/// abort, because a byte copy of a live database can be a torn snapshot.
fn is_unreadable_database(error: &TaskError) -> bool {
    error.code == "BACKUP_NOT_DATABASE" || error.code == "BACKUP_CORRUPT"
}

fn create_safety_copy(directory: &Path, live: &Path) -> Result<PathBuf, TaskError> {
    let stamp = local_timestamp()?;
    let mut candidate = directory.join(format!("{SAFETY_COPY_PREFIX}{stamp}.sqlite3"));
    let mut sequence = 1;
    while candidate.exists() {
        sequence += 1;
        if sequence > 99 {
            return Err(TaskError::new(
                "RESTORE_SAFETY_COPY_FAILED",
                "无法为恢复前的数据生成唯一文件名，已取消恢复。",
            ));
        }
        candidate = directory.join(format!("{SAFETY_COPY_PREFIX}{stamp}-{sequence}.sqlite3"));
    }
    if let Err(error) = vacuum_into(live, &candidate) {
        let _ = fs::remove_file(&candidate);
        // Only unreadable databases fall back to a byte copy: that is the case where a
        // restore is the way out and the safety copy is evidence, not a usable snapshot.
        // A readable but busy or otherwise failing database keeps the safe behaviour:
        // abort and ask the user to retry instead of keeping a possibly torn snapshot.
        if !is_unreadable_database(&error) {
            return Err(TaskError::new(
                "RESTORE_SAFETY_COPY_FAILED",
                format!("无法先保存当前数据，已取消恢复：{}", error.message),
            ));
        }
        fs::copy(live, &candidate).map_err(|copy_error| {
            TaskError::new(
                "RESTORE_SAFETY_COPY_FAILED",
                format!(
                    "无法先保存当前数据，已取消恢复：{}（原样复制也失败：{}）",
                    error.message, copy_error
                ),
            )
        })?;
        persist(&candidate)?;
    }
    Ok(candidate)
}

fn persist(path: &Path) -> Result<(), TaskError> {
    // Flush before the rename, so a power loss cannot leave a renamed but empty file.
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|error| write_failed("无法打开待落盘的临时文件", error))?;
    file.sync_all()
        .map_err(|error| write_failed("无法将临时文件写入磁盘", error))
}

/// Copies the chosen backup into the data directory and re-validates the copy.
/// The checks repeat what `inspect_backup` already answered, because the source file
/// can change (or the copy can be truncated) between the two points in time.
fn stage_source(source: &Path, directory: &Path, expected: &Inspected) -> Result<(), TaskError> {
    let incoming = directory.join(INCOMING_FILE_NAME);
    remove_if_exists(&incoming)?;
    fs::copy(source, &incoming).map_err(|error| write_failed("无法复制备份文件", error))?;
    persist(&incoming)?;
    let staged = match inspect_file(&incoming) {
        Ok(staged) => staged,
        Err(error) => {
            let _ = fs::remove_file(&incoming);
            return Err(error);
        }
    };
    // The bytes must be the ones that were validated, not just a database with a
    // matching row count: a truncated or partly different copy is rejected here.
    let identical = match (file_sha256(source), file_sha256(&incoming)) {
        (Ok(original), Ok(copy)) => original == copy,
        (Err(error), _) | (_, Err(error)) => {
            let _ = fs::remove_file(&incoming);
            return Err(error);
        }
    };
    if staged.schema_version != expected.schema_version
        || staged.tasks != expected.tasks
        || staged.archived != expected.archived
        || staged.notes != expected.notes
        || staged.study_sessions != expected.study_sessions
        || staged.active_stopwatch != expected.active_stopwatch
        || !identical
    {
        let _ = fs::remove_file(&incoming);
        return Err(corrupt("备份文件在复制过程中发生变化，当前数据未改动。"));
    }
    Ok(())
}

/// A restored backup must not revive an authorization that was revoked after
/// it was taken. Change only the staged copy, before swapping it into place:
/// if this fails, the live database and its current grants remain untouched.
fn invalidate_staged_codex_grants(directory: &Path, schema_version: i64) -> Result<(), TaskError> {
    if schema_version < 9 {
        // Older databases have no Codex grants; migration creates an empty table.
        return Ok(());
    }
    let incoming = directory.join(INCOMING_FILE_NAME);
    let mut connection = Connection::open_with_flags(&incoming, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|error| TaskError::storage("无法清除恢复数据中的 Codex 授权", error))?;
    let transaction = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| TaskError::storage("无法开始清除恢复数据中的 Codex 授权", error))?;
    transaction
        .execute("DELETE FROM codex_grants", [])
        .map_err(|error| TaskError::storage("无法清除恢复数据中的 Codex 授权", error))?;
    transaction.execute(
        "DELETE FROM codex_progress_events WHERE changed_at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 days')",
        [],
    ).map_err(|error| TaskError::storage("无法清理恢复数据中过期的 Codex 记录", error))?;
    transaction.execute(
        "DELETE FROM codex_requests WHERE created_at < strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-90 days')",
        [],
    ).map_err(|error| TaskError::storage("无法清理恢复数据中过期的 Codex 请求", error))?;
    transaction
        .commit()
        .map_err(|error| TaskError::storage("无法提交恢复数据中的 Codex 授权清理", error))?;
    connection
        .close()
        .map_err(|(_, error)| TaskError::storage("无法关闭恢复数据", error))?;
    persist(&incoming)
}

fn remove_sidecars(database: &Path) -> Result<(), TaskError> {
    // A normally closed database has none of these. If a crashed run left one, the
    // renamed file would be paired with a stale journal, so it is removed first.
    for suffix in ["-journal", "-wal", "-shm"] {
        let sidecar = PathBuf::from(format!("{}{suffix}", database.to_string_lossy()));
        remove_if_exists(&sidecar)?;
    }
    Ok(())
}

/// A previous run may have stopped between the two renames. Put the old file back
/// before anything else looks at the database, otherwise the next `open_at` would
/// create an empty database and turn a recoverable state into data loss.
fn recover_interrupted_swap(directory: &Path, live: &Path) -> Result<(), TaskError> {
    let outgoing = directory.join(OUTGOING_FILE_NAME);
    if !live.is_file() && outgoing.is_file() {
        fs::rename(&outgoing, live)
            .map_err(|error| write_failed("无法恢复上次中断的替换", error))?;
    }
    Ok(())
}

/// Called by `TaskStore::open_at` before it creates a database: a process that died
/// between the two renames of a restore must not lose its data to a fresh empty file.
pub(crate) fn recover_interrupted_restore(directory: &Path) -> Result<(), TaskError> {
    recover_interrupted_swap(directory, &directory.join(DATABASE_FILE_NAME))
}

/// The two renames that put the staged file in place. At every instant at least one
/// usable database file exists on disk.
fn swap_in(directory: &Path, live: &Path) -> Result<(), TaskError> {
    let incoming = directory.join(INCOMING_FILE_NAME);
    let outgoing = directory.join(OUTGOING_FILE_NAME);
    remove_sidecars(live)?;
    // A leftover from an interrupted run is gone by now (`recover_interrupted_swap`
    // put it back or the live file was fine), so the rename replaces nothing.
    remove_if_exists(&outgoing)?;
    fs::rename(live, &outgoing).map_err(|error| write_failed("无法移走当前任务数据库", error))?;
    if let Err(error) = fs::rename(&incoming, live) {
        let _ = fs::rename(&outgoing, live);
        let _ = fs::remove_file(&incoming);
        return Err(write_failed("无法换入备份文件，当前数据未改动", error));
    }
    Ok(())
}

fn roll_back(directory: &Path, live: &Path, cause: TaskError) -> TaskError {
    let outgoing = directory.join(OUTGOING_FILE_NAME);
    // The incoming file is the one that just failed validation; it carries nothing
    // the user cannot get again from the source file.
    let _ = fs::remove_file(live);
    match fs::rename(&outgoing, live) {
        Ok(()) => TaskError::new(
            "RESTORE_FAILED",
            format!("恢复失败，当前数据未被替换（{}）。", cause.message),
        ),
        Err(error) => TaskError::new(
            "RESTORE_FAILED",
            format!(
                "恢复失败，且未能自动放回原数据库：{error}。恢复前的数据仍在 {}，请手工改名为 {}。",
                OUTGOING_FILE_NAME, DATABASE_FILE_NAME
            ),
        ),
    }
}

/// Replaces the whole database with the chosen backup.
///
/// Order of operations: validate the source (read-only), take the exclusive gate,
/// copy the current database aside, stage and re-validate the source inside the data
/// directory, swap the files, then validate the file that is now live. Every failure
/// before the first rename leaves the current database untouched; a failure after it
/// is rolled back from the file that was just moved aside.
pub fn restore_backup(directory: &Path, source: &Path) -> Result<RestoreReport, TaskError> {
    let directory = ensure_data_directory(directory)?;
    let live = directory.join(DATABASE_FILE_NAME);
    ensure_regular_file(source)?;
    if same_database(source, &live) {
        return Err(validation("不能把当前任务数据库当作恢复来源。"));
    }
    // The staging and swap names are removed or replaced during a restore, so a file
    // the user pointed at under one of those names has to be refused, not deleted.
    for reserved in [INCOMING_FILE_NAME, OUTGOING_FILE_NAME] {
        if same_database(source, &directory.join(reserved)) {
            return Err(validation(
                "恢复来源不能是应用自身的临时文件，请选择真正的备份文件。",
            ));
        }
    }
    // Validate before taking the gate so a wrong file costs no waiting, and so the
    // gate is never held while a user might still change their mind.
    let inspection = inspect_file(source)?;
    let _restore = begin_restore(&live)?;
    recover_interrupted_restore(&directory)?;
    remove_if_exists(&directory.join(OUTGOING_FILE_NAME))?;
    if !live.is_file() {
        return Err(TaskError::new(
            "STORAGE",
            "当前任务数据库不存在，无法先保存当前数据，已取消恢复。",
        ));
    }
    let safety = create_safety_copy(&directory, &live)?;
    stage_source(source, &directory, &inspection)?;
    if inspection.schema_version < SCHEMA_VERSION {
        // Validate the actual upgrade before replacing any current data or
        // revoking its grants. This transaction always rolls back on the private
        // staged file; the source and the report retain their original version.
        if let Err(error) =
            crate::tasks::TaskStore::verify_staged_upgrade(&directory.join(INCOMING_FILE_NAME))
        {
            let _ = fs::remove_file(directory.join(INCOMING_FILE_NAME));
            return Err(TaskError::new(
                "RESTORE_UPGRADE_FAILED",
                format!(
                    "备份无法升级，未替换当前数据；现有任务与授权均已保留（{}）。",
                    error.message
                ),
            ));
        }
    }
    if let Err(error) = invalidate_staged_codex_grants(&directory, inspection.schema_version) {
        let _ = fs::remove_file(directory.join(INCOMING_FILE_NAME));
        return Err(error);
    }
    if let Err(error) = swap_in(&directory, &live) {
        // A failure before the renames leaves the staged copy behind; the live file
        // is untouched, so it is only cleanup.
        let _ = fs::remove_file(directory.join(INCOMING_FILE_NAME));
        return Err(error);
    }
    let restored = match inspect_file(&live) {
        Ok(restored) => restored,
        Err(cause) => return Err(roll_back(&directory, &live, cause)),
    };
    // The safety copy is the record of what was there before; the intermediate file
    // that only existed between two renames has no further use.
    let _ = fs::remove_file(directory.join(OUTGOING_FILE_NAME));
    Ok(RestoreReport {
        path: source.to_string_lossy().into_owned(),
        schema_version: restored.schema_version,
        tasks: restored.tasks,
        archived: restored.archived,
        notes: restored.notes,
        safety_copy_path: display_path(&safety),
        restart_required: true,
    })
}

// ---------------------------------------------------------------------------
// SHA-256
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8]) {
    let mut words = [0_u32; 64];
    for (index, chunk) in block.chunks_exact(4).enumerate() {
        let bytes = [chunk[0], chunk[1], chunk[2], chunk[3]];
        words[index] = u32::from_be_bytes(bytes);
    }
    for index in 16..64 {
        let s0 = words[index - 15].rotate_right(7)
            ^ words[index - 15].rotate_right(18)
            ^ (words[index - 15] >> 3);
        let s1 = words[index - 2].rotate_right(17)
            ^ words[index - 2].rotate_right(19)
            ^ (words[index - 2] >> 10);
        words[index] = words[index - 16]
            .wrapping_add(s0)
            .wrapping_add(words[index - 7])
            .wrapping_add(s1);
    }
    let mut working = *state;
    for index in 0..64 {
        let s1 =
            working[4].rotate_right(6) ^ working[4].rotate_right(11) ^ working[4].rotate_right(25);
        let choice = (working[4] & working[5]) ^ (!working[4] & working[6]);
        let temp1 = working[7]
            .wrapping_add(s1)
            .wrapping_add(choice)
            .wrapping_add(SHA256_K[index])
            .wrapping_add(words[index]);
        let s0 =
            working[0].rotate_right(2) ^ working[0].rotate_right(13) ^ working[0].rotate_right(22);
        let majority =
            (working[0] & working[1]) ^ (working[0] & working[2]) ^ (working[1] & working[2]);
        let temp2 = s0.wrapping_add(majority);
        working[7] = working[6];
        working[6] = working[5];
        working[5] = working[4];
        working[4] = working[3].wrapping_add(temp1);
        working[3] = working[2];
        working[2] = working[1];
        working[1] = working[0];
        working[0] = temp1.wrapping_add(temp2);
    }
    for index in 0..8 {
        state[index] = state[index].wrapping_add(working[index]);
    }
}

/// SHA-256 of a byte slice, hex encoded. The crate has no hashing dependency and
/// the backup is a local KB-sized file, so the algorithm is implemented here rather
/// than adding a dependency to a `--locked --offline` build.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut state = SHA256_H0;
    let mut message = Vec::with_capacity(bytes.len() + 64);
    message.extend_from_slice(bytes);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(bytes.len() as u64).wrapping_mul(8).to_be_bytes());
    for block in message.chunks_exact(64) {
        sha256_compress(&mut state, block);
    }
    state.iter().map(|word| format!("{word:08x}")).collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::TaskStore;
    use std::{
        env,
        fs::OpenOptions,
        time::{SystemTime, UNIX_EPOCH},
    };

    const V1_SCHEMA: &str = include_str!("../migrations/001-task-content.sql");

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
        let directory = parent.join(format!("backup-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        directory
    }

    fn seed_store() -> (PathBuf, TaskStore) {
        let directory = isolated_dir();
        let store = TaskStore::open_at(&directory).expect("task store");
        (directory, store)
    }

    /// Every stored task row, ordered by id, so a round trip can be compared field
    /// by field without depending on insertion order.
    fn task_rows(
        path: &Path,
    ) -> Vec<(
        String,
        String,
        String,
        i64,
        String,
        i64,
        Option<String>,
        Option<String>,
    )> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let rows = {
            let mut statement = connection.prepare(
                "SELECT id, title, description, progress, pool, revision, archived_at, converted_at \
                 FROM tasks ORDER BY id",
            ).unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                    ))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        rows
    }

    fn history_rows(path: &Path) -> Vec<(String, i64, String, String)> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let rows = {
            let mut statement = connection.prepare(
                "SELECT task_id, revision, kind, title FROM task_history ORDER BY task_id, revision",
            ).unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        rows
    }

    fn note_rows(path: &Path) -> Vec<(String, String, String)> {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let rows = {
            let mut statement = connection
                .prepare("SELECT title, body, created_at FROM notes ORDER BY id")
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        connection.close().unwrap();
        rows
    }

    fn set_pragma(path: &Path, statement: &str) {
        let connection = Connection::open(path).unwrap();
        connection.execute_batch(statement).unwrap();
        connection.close().unwrap();
    }

    fn write_v1_database(path: &Path) {
        let connection = Connection::open(path).unwrap();
        connection.execute_batch(V1_SCHEMA).unwrap();
        connection.execute(
            "INSERT INTO tasks (id, creation_key, title, description, progress, pool, revision) \
             VALUES ('v1-task', 'v1-key', '旧版本任务', '旧版本描述', 55, 'today', 2)",
            [],
        ).unwrap();
        connection
            .execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) \
             VALUES ('v1-task', 1, 'created', '旧版本任务', '旧版本描述')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO task_history (task_id, revision, kind, title, description) \
             VALUES ('v1-task', 2, 'edited', '旧版本任务', '旧版本描述')",
                [],
            )
            .unwrap();
        connection.close().unwrap();
    }

    fn three_tasks(store: &TaskStore) {
        let todo = store.create("round-todo", "待办任务", "待办描述").unwrap();
        let today = store.create("round-today", "今日任务", "今日描述").unwrap();
        let today = store.move_to(&today.id, "today", today.revision).unwrap();
        let today = store.set_progress(&today.id, today.revision, 60).unwrap();
        let must = store.create("round-must", "必做任务", "必做描述").unwrap();
        let must = store.move_to(&must.id, "must", must.revision).unwrap();
        store.set_progress(&must.id, must.revision, 100).unwrap();
        store.create_note("灵感一", "正文一").unwrap();
        store.create_note("灵感二", "").unwrap();
        let archived = store
            .create("round-archived", "已归档任务", "归档描述")
            .unwrap();
        store.archive(&archived.id, archived.revision).unwrap();
        let _ = (todo, today);
    }

    #[test]
    fn round_trip_restores_tasks_progress_archive_notes_and_history() {
        let (directory, store) = seed_store();
        three_tasks(&store);
        let live = directory.join(DATABASE_FILE_NAME);
        let before = (task_rows(&live), history_rows(&live), note_rows(&live));
        let backup = directory.join("round-trip.sqlite3");
        let summary = create_backup(&directory, &backup).expect("create backup");
        assert_eq!(summary.path, backup.to_string_lossy().to_string());
        assert_eq!(summary.bytes, fs::metadata(&backup).unwrap().len());
        assert_eq!(summary.sha256, sha256_hex(&fs::read(&backup).unwrap()));
        assert_eq!(summary.sha256.len(), 64);

        // Change every kind of data after the snapshot: content, progress, pool and
        // a new task, so the restore has something wrong to discard.
        let todo = store
            .list()
            .unwrap()
            .into_iter()
            .find(|task| task.title == "待办任务")
            .unwrap();
        store
            .edit(&todo.id, todo.revision, "改过的标题", "改过的描述")
            .unwrap();
        let todo = store.set_progress(&todo.id, todo.revision + 1, 30).unwrap();
        store.move_to(&todo.id, "must", todo.revision).unwrap();
        store
            .create("after-backup", "备份后新增", "不应留下")
            .unwrap();
        assert_ne!(
            (task_rows(&live), history_rows(&live), note_rows(&live)),
            before
        );

        let report = restore_backup(&directory, &backup).expect("restore backup");
        assert_eq!(report.tasks, 4);
        assert_eq!(report.archived, 1);
        assert_eq!(report.notes, 2);
        assert_eq!(report.schema_version, SCHEMA_VERSION);
        assert!(report.restart_required);
        assert_eq!(
            (task_rows(&live), history_rows(&live), note_rows(&live)),
            before
        );

        // The application reopens the restored file and sees exactly the same data.
        let reopened = TaskStore::open_at(&directory).expect("reopen restored database");
        let listed: Vec<(String, i64, String)> = reopened
            .list()
            .unwrap()
            .into_iter()
            .map(|task| (task.title, task.progress, task.pool))
            .collect();
        assert_eq!(listed.len(), 3);
        assert!(listed.contains(&("今日任务".to_string(), 60, "today".to_string())));
        assert!(listed.contains(&("必做任务".to_string(), 100, "must".to_string())));
        assert_eq!(reopened.list_archived().unwrap().len(), 1);
        assert_eq!(reopened.list_notes().unwrap().len(), 2);
        assert_eq!(
            reopened
                .list()
                .unwrap()
                .iter()
                .find(|task| task.title == "待办任务")
                .unwrap()
                .progress,
            0
        );
    }

    #[test]
    fn refuses_an_existing_destination_without_overwriting_it() {
        let (directory, store) = seed_store();
        store.create("keep-key", "保留任务", "描述").unwrap();
        let destination = directory.join("already-there.sqlite3");
        fs::write(&destination, b"do-not-touch").unwrap();
        let error = create_backup(&directory, &destination).unwrap_err();
        assert_eq!(error.code, "VALIDATION");
        assert_eq!(fs::read(&destination).unwrap(), b"do-not-touch");
        // No staging or partial file may be left behind either.
        let leftovers: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("incoming") || name.contains("partial"))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    }

    #[test]
    fn rejects_destination_paths_that_must_not_be_written() {
        let (directory, store) = seed_store();
        store.create("path-key", "任务", "描述").unwrap();
        let relative = Path::new("relative-backup.sqlite3");
        assert_eq!(
            create_backup(&directory, relative).unwrap_err().code,
            "VALIDATION"
        );

        let missing_parent = directory.join("absent").join("backup.sqlite3");
        assert_eq!(
            create_backup(&directory, &missing_parent).unwrap_err().code,
            "VALIDATION"
        );

        let live = directory.join(DATABASE_FILE_NAME);
        let error = create_backup(&directory, &live).unwrap_err();
        assert_eq!(error.code, "VALIDATION");
        assert!(
            inspect_backup(&live).is_ok(),
            "live database must not be touched"
        );
    }

    #[test]
    fn inspects_a_snapshot_and_reports_its_contents() {
        let (directory, store) = seed_store();
        three_tasks(&store);
        let backup = directory.join("inspect.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let inspection = inspect_backup(&backup).unwrap();
        assert_eq!(inspection.application_id, APPLICATION_ID);
        assert_eq!(inspection.schema_version, SCHEMA_VERSION);
        assert_eq!(inspection.quick_check, "ok");
        assert_eq!(
            (inspection.tasks, inspection.archived, inspection.notes),
            (4, 1, 2)
        );
        assert_eq!(inspection.history, history_rows(&backup).len() as i64);
        assert_eq!(inspection.bytes, fs::metadata(&backup).unwrap().len());

        let empty_dir = isolated_dir();
        TaskStore::open_at(&empty_dir).unwrap();
        let empty_backup = empty_dir.join("empty.sqlite3");
        create_backup(&empty_dir, &empty_backup).unwrap();
        let inspection = inspect_backup(&empty_backup).unwrap();
        assert_eq!(
            (
                inspection.tasks,
                inspection.archived,
                inspection.notes,
                inspection.history
            ),
            (0, 0, 0, 0)
        );
    }

    #[test]
    fn rejects_a_truncated_file_as_corrupt() {
        let (directory, store) = seed_store();
        store.create("truncated-key", "任务", "描述").unwrap();
        let backup = directory.join("truncated.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let length = fs::metadata(&backup).unwrap().len();
        OpenOptions::new()
            .write(true)
            .open(&backup)
            .unwrap()
            .set_len(length / 2)
            .unwrap();
        let error = inspect_backup(&backup).unwrap_err();
        assert_eq!(error.code, "BACKUP_CORRUPT");
        let live = directory.join(DATABASE_FILE_NAME);
        let before = fs::read(&live).unwrap();
        assert_eq!(
            restore_backup(&directory, &backup).unwrap_err().code,
            "BACKUP_CORRUPT"
        );
        assert_eq!(fs::read(&live).unwrap(), before);
    }

    #[test]
    fn rejects_a_file_that_is_not_a_database() {
        let directory = isolated_dir();
        let junk = directory.join("junk.sqlite3");
        fs::write(&junk, vec![0x5a_u8; 4096]).unwrap();
        assert_eq!(
            inspect_backup(&junk).unwrap_err().code,
            "BACKUP_NOT_DATABASE"
        );

        let broken_header = directory.join("broken-header.sqlite3");
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.extend_from_slice(&[0_u8; 4000]);
        bytes[0] = b'X';
        fs::write(&broken_header, &bytes).unwrap();
        assert_eq!(
            inspect_backup(&broken_header).unwrap_err().code,
            "BACKUP_NOT_DATABASE"
        );
    }

    #[test]
    fn rejects_a_foreign_application_id() {
        let (directory, store) = seed_store();
        store.create("foreign-key", "任务", "描述").unwrap();
        let backup = directory.join("foreign.sqlite3");
        create_backup(&directory, &backup).unwrap();
        set_pragma(&backup, "PRAGMA application_id = 12345;");
        assert_eq!(inspect_backup(&backup).unwrap_err().code, "BACKUP_FOREIGN");
        let live = directory.join(DATABASE_FILE_NAME);
        let before = fs::read(&live).unwrap();
        assert_eq!(
            restore_backup(&directory, &backup).unwrap_err().code,
            "BACKUP_FOREIGN"
        );
        assert_eq!(fs::read(&live).unwrap(), before);
    }

    #[test]
    fn rejects_a_newer_schema_version() {
        let (directory, store) = seed_store();
        store.create("newer-key", "任务", "描述").unwrap();
        let backup = directory.join("newer.sqlite3");
        create_backup(&directory, &backup).unwrap();
        set_pragma(
            &backup,
            &format!("PRAGMA user_version = {};", SCHEMA_VERSION + 1),
        );
        assert_eq!(
            inspect_backup(&backup).unwrap_err().code,
            "BACKUP_SCHEMA_NEWER"
        );
        assert_eq!(
            restore_backup(&directory, &backup).unwrap_err().code,
            "BACKUP_SCHEMA_NEWER"
        );
    }

    #[test]
    fn accepts_and_restores_an_older_supported_version() {
        let directory = isolated_dir();
        let backup = directory.join("v1.sqlite3");
        write_v1_database(&backup);
        let inspection = inspect_backup(&backup).unwrap();
        assert_eq!(inspection.schema_version, 1);
        assert_eq!(
            (
                inspection.tasks,
                inspection.archived,
                inspection.notes,
                inspection.history
            ),
            (1, 0, 0, 2)
        );

        // The live database already holds data that the old backup must replace.
        let live_dir = directory.join("live");
        fs::create_dir(&live_dir).unwrap();
        let store = TaskStore::open_at(&live_dir).unwrap();
        store.create("newer-task", "更新任务", "描述").unwrap();

        let report = restore_backup(&live_dir, &backup).expect("restore v1 backup");
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.tasks, 1);
        let live = live_dir.join(DATABASE_FILE_NAME);
        assert_eq!(
            read_pragma(&Connection::open(&live).unwrap(), "user_version").unwrap(),
            1
        );

        // Opening the restored file upgrades it in place to the current version.
        let reopened = TaskStore::open_at(&live_dir).unwrap();
        let tasks = reopened.list().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            (
                tasks[0].title.as_str(),
                tasks[0].progress,
                tasks[0].pool.as_str()
            ),
            ("旧版本任务", 55, "today")
        );
        assert_eq!(
            read_pragma(&Connection::open(&live).unwrap(), "user_version").unwrap(),
            SCHEMA_VERSION
        );
    }

    #[test]
    fn backup_and_restore_keep_schedule_blocks() {
        let (directory, store) = seed_store();
        let task = store
            .create("block-backup", "带时间块的任务", "描述")
            .unwrap();
        let block = store
            .create_block(
                &task.id,
                "2026-11-02T09:00",
                "2026-11-02T10:30",
                "backup-block",
            )
            .unwrap();
        let backup = directory.join("schedule.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let inspection = inspect_backup(&backup).unwrap();
        assert_eq!(inspection.schema_version, SCHEMA_VERSION);

        store.delete_block(&block.id, block.revision).unwrap();
        assert!(store.list_blocks(&task.id).unwrap().is_empty());

        let report = restore_backup(&directory, &backup).unwrap();
        assert_eq!(report.schema_version, SCHEMA_VERSION);
        let restored = TaskStore::open_at(&directory).unwrap();
        let blocks = restored.list_blocks(&task.id).unwrap();
        assert_eq!(
            blocks.len(),
            1,
            "the planned block must survive the round trip"
        );
        assert_eq!(
            (blocks[0].start_at.as_str(), blocks[0].end_at.as_str()),
            ("2026-11-02T09:00", "2026-11-02T10:30")
        );
        println!("BLOCK_BACKUP_RESTORE=PASS SCHEMA={}", report.schema_version);
    }

    #[test]
    fn planned_prompt_backup_restore_keeps_skip_and_revokes_codex() {
        let (directory, store) = seed_store();
        let task = store
            .create("planned-backup", "备份计划", "隔离测试")
            .unwrap();
        let today = crate::tasks::local_today().unwrap();
        store
            .create_block(
                &task.id,
                &format!("{today}T09:00"),
                &format!("{today}T10:00"),
                "planned-backup-block",
            )
            .unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        store
            .resolve_planned_prompt(&task.id, &today, task.revision, "skip")
            .unwrap();
        let backup = directory.join("planned-backup.sqlite3");
        create_backup(&directory, &backup).unwrap();
        store.create("after-backup", "备份后任务", "").unwrap();
        restore_backup(&directory, &backup).unwrap();
        let restored = TaskStore::open_at(&directory).unwrap();
        assert!(restored.planned_prompts(&today).unwrap().is_empty());
        assert!(restored.codex_grants().unwrap().is_empty());
        assert_eq!(restored.list().unwrap().len(), 1);
        assert_eq!(restored.list().unwrap()[0].pool, "todo");
    }

    #[test]
    fn keeps_a_safety_copy_of_the_database_it_replaced() {
        let (directory, store) = seed_store();
        store.create("safety-key", "恢复前任务", "描述").unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let before = (task_rows(&live), history_rows(&live));
        let backup = directory.join("safety.sqlite3");
        create_backup(&directory, &backup).unwrap();
        store.create("safety-second", "备份后任务", "描述").unwrap();
        let current = (task_rows(&live), history_rows(&live));

        let report = restore_backup(&directory, &backup).unwrap();
        let safety = PathBuf::from(&report.safety_copy_path);
        assert!(
            safety.is_file(),
            "safety copy missing: {}",
            safety.display()
        );
        assert!(safety
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(SAFETY_COPY_PREFIX));
        assert!(safety
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".sqlite3"));
        assert_eq!(
            fs::canonicalize(safety.parent().unwrap()).unwrap(),
            fs::canonicalize(live.parent().unwrap()).unwrap()
        );
        assert!(
            !report.safety_copy_path.contains(r"\\?\"),
            "path shown to the user: {}",
            report.safety_copy_path
        );
        let safety_inspection = inspect_backup(&safety).unwrap();
        assert_eq!(
            (safety_inspection.tasks, safety_inspection.archived),
            (2, 0)
        );
        // The live file now holds the snapshot; the safety copy holds what was there
        // one instruction before the swap.
        assert_eq!((task_rows(&live), history_rows(&live)), before);
        assert_eq!((task_rows(&safety), history_rows(&safety)), current);
        assert_eq!(safety_inspection.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn only_unreadable_databases_use_the_byte_copy_fallback() {
        assert!(is_unreadable_database(&TaskError::new(
            "BACKUP_NOT_DATABASE",
            "x"
        )));
        assert!(is_unreadable_database(&TaskError::new(
            "BACKUP_CORRUPT",
            "x"
        )));
        assert!(!is_unreadable_database(&TaskError::new("BACKUP_BUSY", "x")));
        assert!(!is_unreadable_database(&TaskError::new("STORAGE", "x")));
    }

    #[test]
    fn restores_over_a_damaged_database_and_keeps_its_bytes() {
        let (directory, store) = seed_store();
        store.create("damaged-key", "备份前任务", "描述").unwrap();
        let backup = directory.join("damaged.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let damaged = b"this is not a database, it is the damage itself".to_vec();
        fs::write(&live, &damaged).unwrap();

        // A damaged live database must not block the recovery it needs.
        let report = restore_backup(&directory, &backup).unwrap();
        let safety = PathBuf::from(&report.safety_copy_path);
        assert!(
            safety.is_file(),
            "safety copy missing: {}",
            safety.display()
        );
        assert_eq!(
            fs::read(&safety).unwrap(),
            damaged,
            "the damaged bytes must be kept as evidence"
        );
        assert_eq!(report.tasks, 1);
        assert_eq!(task_rows(&live).len(), 1);
        assert_eq!(inspect_backup(&live).unwrap().tasks, 1);
    }

    #[test]
    fn a_failed_restore_leaves_the_current_database_unchanged() {
        let (directory, store) = seed_store();
        store.create("failed-first", "现有任务", "描述").unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let before = fs::read(&live).unwrap();
        let backup = directory.join("failed.sqlite3");
        create_backup(&directory, &backup).unwrap();
        store.create("failed-second", "备份后任务", "描述").unwrap();
        let current = fs::read(&live).unwrap();

        // A directory squatting on the staging name makes the copy step fail after the
        // safety copy was taken, which is the only way into the failure path without
        // corrupting the source between two calls.
        let incoming = directory.join(INCOMING_FILE_NAME);
        fs::create_dir(&incoming).unwrap();
        let error = restore_backup(&directory, &backup).unwrap_err();
        assert_eq!(error.code, "BACKUP_WRITE_FAILED");
        assert_eq!(fs::read(&live).unwrap(), current);
        assert_ne!(fs::read(&live).unwrap(), before);
        let safety_files: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(SAFETY_COPY_PREFIX))
            .collect();
        assert_eq!(safety_files.len(), 1, "safety copies: {safety_files:?}");
        fs::remove_dir(&incoming).unwrap();
        // The gate is released even on failure: normal writes work again.
        assert!(store
            .create("failed-third", "恢复失败后任务", "描述")
            .is_ok());
    }

    #[test]
    fn a_swap_failure_removes_the_staged_copy_and_keeps_the_database() {
        let (directory, store) = seed_store();
        store.create("swap-first", "现有任务", "描述").unwrap();
        let backup = directory.join("swap.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let current = fs::read(&live).unwrap();
        // A directory where the journal file should be makes the sidecar cleanup in
        // `swap_in` fail after staging, i.e. after the safety copy and before any
        // rename.
        let blocked_sidecar = directory.join(format!("{DATABASE_FILE_NAME}-journal"));
        fs::create_dir(&blocked_sidecar).unwrap();
        let error = restore_backup(&directory, &backup).unwrap_err();
        assert_eq!(error.code, "BACKUP_WRITE_FAILED");
        assert!(
            !directory.join(INCOMING_FILE_NAME).exists(),
            "staged copy must be cleaned up"
        );
        assert_eq!(fs::read(&live).unwrap(), current);
        fs::remove_dir(&blocked_sidecar).unwrap();
        assert!(store
            .create("swap-second", "恢复失败后任务", "描述")
            .is_ok());
    }

    #[test]
    fn restores_an_empty_backup_over_existing_data() {
        let (directory, store) = seed_store();
        let live = directory.join(DATABASE_FILE_NAME);
        let empty_backup = directory.join("empty-backup.sqlite3");
        let summary = create_backup(&directory, &empty_backup).unwrap();
        assert!(summary.bytes > 0);
        store.create("empty-a", "任务一", "描述").unwrap();
        store.create("empty-b", "任务二", "描述").unwrap();
        store.create_note("灵感", "正文").unwrap();

        let report = restore_backup(&directory, &empty_backup).unwrap();
        assert_eq!((report.tasks, report.archived, report.notes), (0, 0, 0));
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert!(reopened.list().unwrap().is_empty());
        assert!(reopened.list_notes().unwrap().is_empty());
        assert_eq!(inspect_backup(&live).unwrap().tasks, 0);
        let safety = inspect_backup(&PathBuf::from(&report.safety_copy_path)).unwrap();
        assert_eq!((safety.tasks, safety.notes), (2, 1));
    }

    #[test]
    fn writes_after_the_snapshot_are_not_merged_back() {
        let (directory, store) = seed_store();
        let backup = directory.join("no-merge.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let before = task_rows(&live);
        let added = store
            .create("after-snapshot", "快照后新增", "描述")
            .unwrap();
        store.archive(&added.id, added.revision).ok();
        store.create_note("快照后灵感", "正文").unwrap();
        store
            .create("after-snapshot-2", "快照后新增二", "描述")
            .unwrap();

        restore_backup(&directory, &backup).unwrap();
        assert_eq!(task_rows(&live), before);
        assert_eq!(note_rows(&live).len(), 0);
        assert!(!task_rows(&live).iter().any(|row| row.1 == "快照后新增"));
        let reopened = TaskStore::open_at(&directory).unwrap();
        assert!(reopened.list().unwrap().is_empty());
        assert!(reopened.list_archived().unwrap().is_empty());
    }

    #[test]
    fn store_operations_and_backups_are_refused_while_a_restore_runs() {
        let (directory, store) = seed_store();
        store.create("gate-key", "任务", "描述").unwrap();
        let backup = directory.join("gate.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let held = begin_restore(&live).unwrap();
        let error = store.create("blocked", "阻止", "描述").unwrap_err();
        assert_eq!(error.code, "RESTORE_IN_PROGRESS");
        assert_eq!(store.list().unwrap_err().code, "RESTORE_IN_PROGRESS");
        assert_eq!(
            create_backup(&directory, &directory.join("blocked.sqlite3"))
                .unwrap_err()
                .code,
            "RESTORE_IN_PROGRESS"
        );
        assert_eq!(
            restore_backup(&directory, &backup).unwrap_err().code,
            "RESTORE_IN_PROGRESS"
        );
        assert!(!directory.join("blocked.sqlite3").exists());
        drop(held);
        assert!(store.create("allowed", "允许", "描述").is_ok());
        assert!(restore_backup(&directory, &backup).is_ok());
    }

    #[test]
    fn restore_rejects_the_live_database_and_missing_files() {
        let (directory, store) = seed_store();
        store.create("self-key", "任务", "描述").unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        assert_eq!(
            restore_backup(&directory, &live).unwrap_err().code,
            "VALIDATION"
        );
        let missing = directory.join("absent.sqlite3");
        assert_eq!(inspect_backup(&missing).unwrap_err().code, "VALIDATION");
        assert_eq!(
            restore_backup(&directory, &missing).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(inspect_backup(&directory).unwrap_err().code, "VALIDATION");
    }

    #[test]
    fn recovers_a_database_left_behind_by_an_interrupted_swap() {
        let (directory, store) = seed_store();
        store
            .create("interrupted-key", "中断前任务", "描述")
            .unwrap();
        let live = directory.join(DATABASE_FILE_NAME);
        let expected = task_rows(&live);
        // The process would have stopped between the two renames: the live name is
        // gone and the previous database sits under the outgoing name.
        fs::rename(&live, directory.join(OUTGOING_FILE_NAME)).unwrap();
        assert!(!live.exists());
        let reopened = TaskStore::open_at(&directory).expect("start-up recovery");
        assert_eq!(task_rows(&live), expected);
        assert_eq!(reopened.list().unwrap().len(), 1);
        assert!(
            !directory.join(OUTGOING_FILE_NAME).exists(),
            "outgoing file must be consumed"
        );
        assert_eq!(
            read_pragma(&Connection::open(&live).unwrap(), "user_version").unwrap(),
            SCHEMA_VERSION
        );
    }

    #[test]
    fn refuses_an_application_temp_file_as_the_restore_source() {
        let (directory, store) = seed_store();
        store.create("reserved-key", "任务", "描述").unwrap();
        let backup = directory.join("valid.sqlite3");
        create_backup(&directory, &backup).unwrap();
        let reserved = directory.join(INCOMING_FILE_NAME);
        fs::copy(&backup, &reserved).unwrap();
        let before = fs::read(&reserved).unwrap();
        assert_eq!(
            restore_backup(&directory, &reserved).unwrap_err().code,
            "VALIDATION"
        );
        assert_eq!(
            fs::read(&reserved).unwrap(),
            before,
            "refused file must not be deleted"
        );
    }

    #[test]
    fn sha256_matches_the_published_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"The quick brown fox jumps over the lazy dog"),
            "d7a8fbb307d7809469ca9abcb0082e4f8d5651e46d3cdb762d02d0bf37c9e592"
        );
        // 56 bytes is the length where the padding adds a second block.
        assert_eq!(
            sha256_hex(&vec![b'a'; 1000]),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
        );
    }
}
