use std::{fs::OpenOptions, path::Path};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

const SCHEMA: &str = include_str!("../migrations/001-connectivity.sql");
const MARKER: &str = "ep08-isolated-connectivity";

#[derive(Debug, Serialize)]
pub struct StorageCheck {
    pub database_path: String,
    pub sqlite_version: String,
    pub marker: String,
    pub closed_and_reopened: bool,
}

/// Create one isolated technical check database. Refuses to overwrite any file.
pub fn check_new_database(path: &Path) -> Result<StorageCheck, String> {
    if !path.is_absolute() {
        return Err("隔离数据库路径必须是绝对路径。".into());
    }
    let created = OpenOptions::new().write(true).create_new(true).open(path)
        .map_err(|error| format!("无法创建新的隔离数据库：{error}"))?;
    drop(created);

    let mut connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|error| format!("无法打开隔离数据库：{error}"))?;
    let transaction = connection.transaction()
        .map_err(|error| format!("无法开始技术检查事务：{error}"))?;
    transaction.execute_batch(SCHEMA)
        .map_err(|error| format!("无法应用技术检查 schema：{error}"))?;
    transaction.execute("INSERT INTO ep08_connectivity_check (id, marker) VALUES (1, ?1)", [MARKER])
        .map_err(|error| format!("无法写入技术检查记录：{error}"))?;
    transaction.commit().map_err(|error| format!("无法提交技术检查：{error}"))?;
    let before: String = connection.query_row(
        "SELECT marker FROM ep08_connectivity_check WHERE id = 1", [], |row| row.get(0),
    ).map_err(|error| format!("无法读取技术检查记录：{error}"))?;
    if before != MARKER { return Err("关闭前读取结果不一致。".into()); }
    #[cfg(test)]
    println!("BEFORE_CLOSE_MARKER={before}");
    connection.close().map_err(|(_, error)| format!("无法关闭第一次连接：{error}"))?;

    let reopened = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|error| format!("无法重新打开隔离数据库：{error}"))?;
    let after: String = reopened.query_row(
        "SELECT marker FROM ep08_connectivity_check WHERE id = 1", [], |row| row.get(0),
    ).map_err(|error| format!("重新打开后无法读取技术检查记录：{error}"))?;
    let schema_version: i64 = reopened.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| format!("无法读取技术检查 schema 版本：{error}"))?;
    let sqlite_version: String = reopened.query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .map_err(|error| format!("无法读取 SQLite 版本：{error}"))?;
    if after != MARKER || schema_version != 1 {
        return Err("重新打开后的技术检查结果不一致。".into());
    }
    #[cfg(test)]
    println!("AFTER_REOPEN_MARKER={after} SCHEMA_VERSION={schema_version}");
    reopened.close().map_err(|(_, error)| format!("无法关闭重开连接：{error}"))?;
    Ok(StorageCheck {
        database_path: path.to_string_lossy().into_owned(),
        sqlite_version,
        marker: after,
        closed_and_reopened: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

    fn isolated_dir() -> PathBuf {
        let parent = PathBuf::from(env::var_os("EP08_TEST_DIR").expect("EP08_TEST_DIR must identify an isolated existing test directory"));
        assert!(parent.is_absolute() && parent.is_dir());
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = parent.join(format!("test-{}-{unique}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn writes_closes_reopens_and_can_be_opened_again() {
        let path = isolated_dir().join("connectivity.sqlite3");
        let outcome = check_new_database(&path).expect("isolated connectivity check");
        assert!(outcome.closed_and_reopened);
        assert_eq!(outcome.marker, MARKER);
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let (count, marker): (i64, String) = connection.query_row(
            "SELECT COUNT(*), MIN(marker) FROM ep08_connectivity_check", [], |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!((count, marker.as_str()), (1, MARKER));
        connection.close().unwrap();
        println!("DATABASE={} SQLITE_VERSION={} REOPEN=PASS", path.display(), outcome.sqlite_version);
    }

    #[test]
    fn refuses_to_overwrite_existing_file() {
        let path = isolated_dir().join("existing.sqlite3");
        fs::write(&path, b"preserve-existing-data").unwrap();
        assert!(check_new_database(&path).is_err());
        assert_eq!(fs::read(path).unwrap(), b"preserve-existing-data");
    }

    #[test]
    fn rejects_relative_and_missing_parent_paths() {
        assert!(check_new_database(Path::new("relative.sqlite3")).is_err());
        assert!(check_new_database(&isolated_dir().join("absent").join("check.sqlite3")).is_err());
    }

    #[test]
    fn simultaneous_checks_do_not_overwrite_the_same_file() {
        let path = isolated_dir().join("raced.sqlite3");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2).map(|_| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || { barrier.wait(); check_new_database(&path) })
        }).collect();
        let results: Vec<_> = handles.into_iter().map(|handle| handle.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let count: i64 = connection.query_row("SELECT COUNT(*) FROM ep08_connectivity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 1);
        connection.close().unwrap();
    }
}
