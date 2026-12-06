//! EP58 F11: the current user's Windows Startup-folder entry.
//!
//! The entry is one `.cmd` file in `%APPDATA%\Microsoft\Windows\Start Menu\
//! Programs\Startup` that starts the current executable with `--background`.
//! Nothing is written to the registry, no scheduled task is created and no
//! administrator rights are needed. The switch state is always read from the
//! file system, so the interface cannot drift from what Windows will actually
//! run at the next sign-in. Disabling deletes exactly that one file.
//!
//! A batch file is parsed by `cmd.exe` with the console (OEM) code page, not
//! UTF-8, and the user's profile path can contain Chinese characters. The script
//! is therefore encoded with the local OEM code page and the round trip is
//! verified before the command reports success.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Serialize;

/// The file name is fixed so the state can be read back without a stored copy.
const FILE_NAME: &str = "task-center-background.cmd";
/// The startup script must never open the main window unless a reminder is due.
const BACKGROUND_ARGUMENT: &str = "--background";
/// Test-only override of the Startup folder; see `startup_location`.
const TEST_STARTUP_DIR_ENV: &str = "EP58_STARTUP_DIR";
/// The first line keeps the file recognizable as ours on inspection.
const SCRIPT_MARKER: &str = "rem task-center-background";

/// What the settings area displays: the file's real state, its full path, and
/// why it could not be read/applied when that happened. `enabled` is always the
/// file system's answer, never a cached preference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartupState {
    pub enabled: bool,
    pub path: String,
    pub error: Option<String>,
}

pub fn current() -> StartupState {
    match startup_location() {
        Ok(path) => inspect(&path),
        Err(message) => failed(PathBuf::new(), message),
    }
}

pub fn set(enabled: bool) -> StartupState {
    let path = match startup_location() {
        Ok(path) => path,
        Err(message) => return failed(PathBuf::new(), message),
    };
    if !enabled {
        return match remove_script(&path) {
            Ok(()) => inspect(&path),
            Err(message) => failed_after(&path, message),
        };
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return failed_after(&path, format!("无法确定当前程序路径：{error}")),
    };
    match write_script(&path, &exe) {
        Ok(()) => inspect(&path),
        Err(message) => failed_after(&path, message),
    }
}

/// The installer invokes this before removing the executable. Only the exact
/// script generated for this executable is ours; foreign/edited entries stay.
pub fn cleanup_current_executable() -> Result<bool, String> {
    let path = startup_location()?;
    let exe = std::env::current_exe().map_err(|error| format!("无法确定当前程序路径：{error}"))?;
    remove_matching_script(&path, &exe)
}

fn remove_matching_script(path: &Path, exe: &Path) -> Result<bool, String> {
    use std::io::Read;
    #[cfg(windows)]
    use std::os::windows::fs::{OpenOptionsExt, MetadataExt};
    let Some(expected) = encode_console(&script_text(exe)) else { return Ok(false); };
    let mut options = fs::OpenOptions::new();
    options.read(true);
    // Hold an exclusive handle from validation through deletion, so another
    // process cannot replace an owned script with a foreign one in between.
    #[cfg(windows)]
    options.access_mode(windows::Win32::Foundation::GENERIC_READ.0 | windows::Win32::Storage::FileSystem::DELETE.0)
        .share_mode(0).custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT.0);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(format!("无法核对登录启动文件：{error}")),
    };
    let metadata = file.metadata().map_err(|error| format!("无法核对登录启动文件属性：{error}"))?;
    #[cfg(windows)]
    if metadata.file_attributes() & windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 { return Ok(false); }
    if metadata.len() != expected.len() as u64 { return Ok(false); }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| format!("无法读取登录启动文件：{error}"))?;
    if bytes != expected { return Ok(false); }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{SetFileInformationByHandle, FileDispositionInfo, FILE_DISPOSITION_INFO}};
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfo,
                &disposition as *const _ as *const core::ffi::c_void, std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32)
        }.map_err(|error| format!("无法移除本程序的登录启动文件：{error}"))?;
    }
    #[cfg(not(windows))]
    {
        drop(file);
        fs::remove_file(path).map_err(|error| format!("无法移除本程序的登录启动文件：{error}"))?;
    }
    Ok(true)
}

/// EP58: the production location is always the current user's Startup folder.
/// `EP58_STARTUP_DIR` is a test-only isolation override. Workspace executables
/// can run at low integrity and fail to write the real folder; ordinary-user
/// temporary copies have now passed a reversible real-folder write/read/remove
/// test. Most E2E still use an isolated directory and protect the real folder.
/// An override that
/// is not an existing absolute directory is refused instead of falling back.
fn startup_location() -> Result<PathBuf, String> {
    if let Some(directory) = std::env::var_os(TEST_STARTUP_DIR_ENV).filter(|value| !value.is_empty()) {
        let directory = PathBuf::from(directory);
        if !directory.is_absolute() || !directory.is_dir() {
            return Err("EP58_STARTUP_DIR 必须是已存在的绝对目录。".into());
        }
        return Ok(directory.join(FILE_NAME));
    }
    let appdata = std::env::var_os("APPDATA").filter(|value| !value.is_empty())
        .ok_or_else(|| "无法定位当前用户的启动文件夹（APPDATA 未设置）。".to_string())?;
    // Push one component at a time: joining the whole relative string would keep
    // forward slashes in `Display`, and the settings area shows this exact path.
    let mut path = PathBuf::from(appdata);
    for part in ["Microsoft", "Windows", "Start Menu", "Programs", "Startup"] {
        path.push(part);
    }
    Ok(path.join(FILE_NAME))
}

fn inspect(path: &Path) -> StartupState {
    let display = path.to_string_lossy().into_owned();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return StartupState { enabled: false, path: display, error: None };
        }
        Err(error) => {
            return StartupState {
                enabled: path.is_file(),
                path: display,
                error: Some(format!("无法读取启动文件：{error}")),
            };
        }
    };
    let text = match decode_console(&bytes) {
        Some(text) => text,
        None => {
            return StartupState {
                enabled: true,
                path: display,
                error: Some("启动文件内容无法识别，关闭后重新开启即可刷新。".into()),
            };
        }
    };
    let mut error = None;
    if !text.contains(SCRIPT_MARKER) || !text.contains(BACKGROUND_ARGUMENT) {
        error = Some("启动文件不是任务中心写入的格式，关闭后重新开启即可刷新。".into());
    } else if let Ok(exe) = std::env::current_exe() {
        if !text.contains(&batch_path(&exe)) {
            error = Some("启动文件当前指向其他程序，关闭后重新开启即可刷新。".into());
        }
    }
    StartupState { enabled: true, path: display, error }
}

fn failed(path: PathBuf, message: impl Into<String>) -> StartupState {
    StartupState {
        enabled: false,
        path: path.to_string_lossy().into_owned(),
        error: Some(message.into()),
    }
}

/// Keeps the file system's real answer after a failed write/delete attempt: if
/// the file is still there the switch stays on and the reason is shown.
fn failed_after(path: &Path, message: impl Into<String>) -> StartupState {
    StartupState {
        enabled: path.is_file(),
        path: path.to_string_lossy().into_owned(),
        error: Some(message.into()),
    }
}

fn write_script(path: &Path, exe: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("无法创建启动文件夹：{error}"))?;
    }
    let text = script_text(exe);
    let bytes = encode_console(&text)
        .ok_or_else(|| "当前程序路径无法写入 Windows 启动脚本（编码不受支持）。".to_string())?;
    fs::write(path, &bytes).map_err(|error| format!("无法写入启动文件：{error}"))?;
    // Read back so a half-written file is never reported as an enabled switch.
    let written = fs::read(path).map_err(|error| format!("无法校验启动文件：{error}"))?;
    if written != bytes {
        return Err("启动文件写入后校验不一致，请重试。".into());
    }
    Ok(())
}

fn remove_script(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法删除启动文件：{error}")),
    }
}

/// Percent signs are expanded even inside quotes in a batch file. Doubling each
/// one preserves the literal executable path rather than expanding environment
/// variables or accidentally changing the command.
fn batch_path(exe: &Path) -> String {
    exe.to_string_lossy().replace('%', "%%")
}

fn script_text(exe: &Path) -> String {
    // CRLF is what cmd.exe expects; `start` keeps the launcher from waiting for
    // the application and the empty title argument consumes the first quote pair.
    // Disable delayed expansion so literal exclamation marks in paths remain intact.
    format!(
        "@echo off\r\nsetlocal DisableDelayedExpansion\r\n{}: start Task Center in the background at sign-in.\r\nstart \"\" \"{}\" {}\r\n",
        SCRIPT_MARKER,
        batch_path(exe),
        BACKGROUND_ARGUMENT,
    )
}

#[cfg(windows)]
mod console_codec {
    use std::{ffi::OsString, os::windows::ffi::{OsStrExt, OsStringExt}, ptr};

    #[link(name = "kernel32")]
    extern "system" {
        fn GetOEMCP() -> u32;
        fn WideCharToMultiByte(
            code_page: u32,
            flags: u32,
            wide: *const u16,
            wide_len: i32,
            multi: *mut u8,
            multi_len: i32,
            default_char: *const u8,
            used_default: *mut i32,
        ) -> i32;
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            multi: *const u8,
            multi_len: i32,
            wide: *mut u16,
            wide_len: i32,
        ) -> i32;
    }

    pub fn encode(text: &str) -> Option<Vec<u8>> {
        let wide: Vec<u16> = std::ffi::OsStr::new(text).encode_wide().collect();
        if wide.is_empty() {
            return Some(Vec::new());
        }
        unsafe {
            let code_page = GetOEMCP();
            let size = WideCharToMultiByte(code_page, 0, wide.as_ptr(), wide.len() as i32, ptr::null_mut(), 0, ptr::null(), ptr::null_mut());
            if size <= 0 {
                return None;
            }
            let mut buffer = vec![0_u8; size as usize];
            let written = WideCharToMultiByte(code_page, 0, wide.as_ptr(), wide.len() as i32, buffer.as_mut_ptr(), size, ptr::null(), ptr::null_mut());
            if written != size {
                return None;
            }
            Some(buffer)
        }
    }

    pub fn decode(bytes: &[u8]) -> Option<String> {
        if bytes.is_empty() {
            return Some(String::new());
        }
        unsafe {
            let code_page = GetOEMCP();
            let size = MultiByteToWideChar(code_page, 0, bytes.as_ptr(), bytes.len() as i32, ptr::null_mut(), 0);
            if size <= 0 {
                return None;
            }
            let mut wide = vec![0_u16; size as usize];
            let written = MultiByteToWideChar(code_page, 0, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), size);
            if written != size {
                return None;
            }
            OsString::from_wide(&wide).into_string().ok()
        }
    }
}

#[cfg(windows)]
fn encode_console(text: &str) -> Option<Vec<u8>> {
    let bytes = console_codec::encode(text)?;
    // A character the local code page cannot represent would make cmd.exe parse a
    // different path; refuse instead of writing a broken startup entry.
    if console_codec::decode(&bytes).as_deref() != Some(text) {
        return None;
    }
    Some(bytes)
}

#[cfg(windows)]
fn decode_console(bytes: &[u8]) -> Option<String> {
    console_codec::decode(bytes)
}

#[cfg(not(windows))]
fn encode_console(text: &str) -> Option<Vec<u8>> {
    Some(text.as_bytes().to_vec())
}

#[cfg(not(windows))]
fn decode_console(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;
    fn isolated() -> PathBuf {
        let parent = PathBuf::from(std::env::var_os("EP09_TEST_DIR").expect("isolated EP09_TEST_DIR is required"));
        assert!(parent.is_absolute() && parent.is_dir());
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let directory = parent.join(format!("uninstall-startup-{}-{nonce}", std::process::id()));
        fs::create_dir(&directory).unwrap(); directory
    }
    #[test]
    fn uninstall_removes_only_the_exact_current_executable_script() {
        let directory = isolated(); let script = directory.join(FILE_NAME);
        let exe = directory.join("current.exe"); let other = directory.join("foreign.exe");
        write_script(&script, &other).unwrap(); let before = fs::read(&script).unwrap();
        assert!(!remove_matching_script(&script, &exe).unwrap()); assert_eq!(fs::read(&script).unwrap(), before);
        write_script(&script, &exe).unwrap(); assert!(remove_matching_script(&script, &exe).unwrap());
        assert!(!script.exists()); assert!(!remove_matching_script(&script, &exe).unwrap());
    }
    #[test]
    fn uninstall_preserves_edited_or_unrecognized_scripts() {
        let directory = isolated(); let script = directory.join(FILE_NAME); let exe = directory.join("current.exe");
        let edited = format!("{}rem user addition\r\n", script_text(&exe));
        fs::write(&script, encode_console(&edited).unwrap()).unwrap();
        assert!(!remove_matching_script(&script, &exe).unwrap()); assert_eq!(decode_console(&fs::read(&script).unwrap()).unwrap(), edited);
    }
    #[cfg(windows)]
    #[test]
    fn uninstall_leaves_a_locked_script_unchanged() {
        use std::os::windows::fs::OpenOptionsExt;
        let directory = isolated(); let script = directory.join(FILE_NAME); let exe = directory.join("current.exe");
        write_script(&script, &exe).unwrap(); let before = fs::read(&script).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&script).unwrap();
        assert!(remove_matching_script(&script, &exe).is_err()); drop(lock);
        assert_eq!(fs::read(&script).unwrap(), before);
    }
}
