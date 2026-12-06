use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    Manager, State, WebviewUrl, WebviewWindowBuilder,
};

use crate::backup::{self, BackupInspection, BackupSummary, RestoreReport};
use crate::codex::CodexProgressEvent;
use crate::codex_transport::{self, CodexServer, RetentionWorker};
use crate::local_time::{self, LocalTimeInspection, ScheduleProjection};
use crate::review::{self, ReviewReport};
use crate::study_timer::{self, ActiveStudyStopwatch, StudyDay, StudySession, StudyTrend};
#[cfg(test)]
use crate::tasks::SCHEMA_VERSION;
use crate::tasks::{
    local_today, CopySnapshot, Deadline, DueReminder, Note, PlannedPrompt, ReminderEvent,
    ReminderState, Settlement, Task, TaskBlock, TaskError, TaskStore, DATABASE_FILE_NAME,
};

/// EP58: the current-user Startup-folder entry behind the settings switch.
mod startup;
mod system_reminder;

/// Installer-only cleanup runs before the Tauri runtime, instance mutex or any
/// database is opened. Its strict flag cannot turn a normal launch into cleanup.
pub fn uninstall_cleanup_exit_code() -> Option<i32> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.len() != 1 || arguments[0] != "--uninstall-cleanup" {
        return None;
    }
    Some(match startup::cleanup_current_executable() {
        Ok(removed) => {
            eprintln!(
                "UNINSTALL_STARTUP_CLEANUP={}",
                if removed {
                    "REMOVED"
                } else {
                    "NOT_OWNED_OR_ABSENT"
                }
            );
            0
        }
        Err(error) => {
            eprintln!("UNINSTALL_STARTUP_CLEANUP=FAILED message={error}");
            1
        }
    })
}

/// Due reminders surfaced by a startup check, retained for this day's banner
/// after its rendered entries have been acknowledged in the database.
#[derive(Clone)]
struct StartupDue {
    date: String,
    reminders: Vec<DueReminder>,
}

struct RuntimeState {
    /// F7: a restore replaces the database file, so the store is reopened after it
    /// and kept behind a lock that the commands read it through.
    store: RwLock<Result<TaskStore, TaskError>>,
    data_directory: Result<PathBuf, TaskError>,
    /// EP58: `Some` only when this process ran a startup check that found entries.
    startup: RwLock<Option<StartupDue>>,
    codex_server: Mutex<Option<CodexServer>>,
    codex_error: Mutex<Option<String>>,
    codex_retention: Mutex<Option<RetentionWorker>>,
    codex_management: Mutex<()>,
    system_reminders: Mutex<Option<system_reminder::Worker>>,
}

impl RuntimeState {
    fn store(&self) -> Result<TaskStore, TaskError> {
        self.store
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(Clone::clone)
            .map_err(Clone::clone)
    }

    fn data_directory(&self) -> Result<&Path, TaskError> {
        self.data_directory.as_deref().map_err(Clone::clone)
    }

    fn with_system_reminder_worker(
        &self,
        app: &tauri::AppHandle,
        kind: system_reminder::NotificationKind,
        submit: impl FnOnce(&system_reminder::Worker),
    ) {
        let mut worker = self
            .system_reminders
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if worker.is_none() {
            let app = app.clone();
            let on_click = Arc::new(move || {
                let shown_app = app.clone();
                let _ = app.run_on_main_thread(move || {
                    if !shown_app.state::<ShutdownState>().is_quitting() {
                        show_main_window(&shown_app);
                    }
                });
            });
            match system_reminder::Worker::start(on_click) {
                Ok(started) => *worker = Some(started),
                Err(error) => {
                    system_reminder::record_worker_failure(kind, &error.to_string());
                    eprintln!("SYSTEM_REMINDER_WORKER_START=FAILED message={error}");
                    return;
                }
            }
        }
        if let Some(worker) = worker.as_ref() {
            submit(worker);
        }
    }

    fn notify_system(
        &self,
        app: &tauri::AppHandle,
        store: TaskStore,
        date: &str,
        due: &[DueReminder],
    ) {
        self.with_system_reminder_worker(
            app,
            system_reminder::NotificationKind::Deadline,
            |worker| worker.submit(store, date, due),
        );
    }

    fn start_codex(&self, app: &tauri::AppHandle) -> Result<(), TaskError> {
        {
            let mut retention = self
                .codex_retention
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if retention.is_none() {
                match codex_transport::start_retention(self.store()?) {
                    Ok(worker) => *retention = Some(worker),
                    Err(message) => {
                        *self
                            .codex_error
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner()) = Some(message.clone());
                        return Err(TaskError::new("CODEX_RETENTION", message));
                    }
                }
            }
        }
        let mut server = self
            .codex_server
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if server.is_some() {
            return Ok(());
        }
        let app = app.clone();
        let changed = Arc::new(move |task_id: &str, progress: i64| {
            if progress == 100 {
                app.state::<RuntimeState>().forget_startup_task(task_id);
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ =
                    window.eval("window.dispatchEvent(new Event('task-center:codex-progress'));");
            }
        });
        let result = codex_transport::start_server(self.data_directory()?, self.store()?, changed);
        match result {
            Ok(started) => {
                *server = Some(started);
                *self
                    .codex_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = None;
                Ok(())
            }
            Err(message) => {
                *self
                    .codex_error
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) = Some(message.clone());
                Err(TaskError::new("CODEX_CONNECTION", message))
            }
        }
    }

    /// Serialize the eligibility read and cache update with invalidation. A
    /// completion that commits during the read must not leave a stale cached item.
    /// A later CHECK that finds nothing keeps entries not yet read by the banner.
    fn check_startup_due(
        &self,
        store: &TaskStore,
        date: &str,
    ) -> Result<Vec<DueReminder>, TaskError> {
        let mut cached = self
            .startup
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let reminders = store.due_reminders(date)?;
        if !reminders.is_empty() {
            *cached = Some(StartupDue {
                date: date.to_string(),
                reminders: reminders.clone(),
            });
        }
        Ok(reminders)
    }

    fn forget_startup_task(&self, task_id: &str) {
        let mut cached = self
            .startup
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(due) = cached.as_mut() {
            due.reminders.retain(|reminder| reminder.task_id != task_id);
        }
    }

    fn clear_startup_due(&self) {
        *self
            .startup
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        // A restored backup also replaces the notification episode; retire its
        // old icon and in-memory suppression before checking the restored data.
        self.stop_system_reminders();
    }

    fn stop_system_reminders(&self) {
        let worker = self
            .system_reminders
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        drop(worker);
    }

    fn startup_due(&self, date: &str) -> Vec<DueReminder> {
        self.startup
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .filter(|due| due.date == date)
            .map(|due| due.reminders.clone())
            .unwrap_or_default()
    }

    /// Opens the database that `restore_backup` just put in place. A failure is not
    /// turned into a restore error: the file was validated before the swap, so the
    /// report stays truthful and the error is visible in the process log.
    fn reopen(&self) {
        let reopened = match self.data_directory() {
            Ok(directory) => TaskStore::open_at(directory),
            Err(error) => Err(error),
        };
        match &reopened {
            Ok(_) => eprintln!("RESTORE_REOPEN=OK"),
            Err(error) => eprintln!(
                "RESTORE_REOPEN_FAILED code={} message={}",
                error.code, error.message
            ),
        }
        *self
            .store
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = reopened;
    }
}

/// F8: the one flag that separates "hide the window" from "really quit". Closing the
/// window only hides it until this is set; the tray item and `quit_app` both set it
/// before asking the app to exit, so the close handler lets that exit through.
struct ShutdownState {
    quitting: AtomicBool,
}

impl ShutdownState {
    fn new() -> Self {
        Self {
            quitting: AtomicBool::new(false),
        }
    }

    fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    fn request_quit(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }
}

/// F8: one exit path for the tray menu and the settings button. The flag is set before
/// `exit` so the main window's close handler does not turn this close into a hide.
fn request_quit(app: &tauri::AppHandle) {
    app.state::<ShutdownState>().request_quit();
    if let Some(state) = app.try_state::<RuntimeState>() {
        state.stop_system_reminders();
    }
    eprintln!("APP_QUIT_REQUESTED=1");
    app.exit(0);
}

fn show_main_window(app: &tauri::AppHandle) {
    match app.get_webview_window("main") {
        Some(window) => {
            // A window hidden by the close button is not minimized, but the user can
            // also minimize before choosing the tray item; restore before focusing.
            if let Err(error) = window.unminimize() {
                eprintln!("WINDOW_UNMINIMIZE_FAILED message={error}");
            }
            let shown = match window.show() {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("WINDOW_SHOW_FAILED message={error}");
                    false
                }
            };
            if let Err(error) = window.set_focus() {
                eprintln!("WINDOW_FOCUS_FAILED message={error}");
            }
            // Windows may show the native window without delivering a WebView
            // focus/visibility event. Explicitly refresh plans for every show
            // path, including the tray and a second app launch.
            if shown {
                match window.eval("window.dispatchEvent(new Event('task-center:window-shown'));") {
                    Ok(()) => eprintln!("WINDOW_SHOWN_EVENT=1"),
                    Err(error) => eprintln!("WINDOW_SHOWN_EVENT_FAILED message={error}"),
                }
            }
            eprintln!("TRAY_SHOW_WINDOW=OK");
        }
        None => eprintln!("TRAY_SHOW_WINDOW_FAILED reason=main-window-missing"),
    }
}

/// EP37: one running instance per machine. The primary instance holds a fixed
/// loopback port for its whole lifetime; a second launch asks that port to show
/// the main window and exits without touching the data directory. Fixed ports can
/// be occupied by unrelated programs, so a bound port is not enough: the reply
/// must carry this application's token, otherwise the next port is tried.
///
/// EP58: a second launch started by the sign-in entry sends `CHECK` instead of
/// `SHOW`. The primary re-runs the reminder check and only shows the window when
/// something is due, so logging in next to a running hidden app stays quiet.
const INSTANCE_PORT_FIRST: u16 = 47654;
const INSTANCE_PORT_LAST: u16 = 47663;
const INSTANCE_SHOW_REQUEST: &[u8] = b"SHOW\n";
const INSTANCE_CHECK_REQUEST: &[u8] = b"CHECK\n";
const INSTANCE_SHOW_REPLY: &str = "TASK-CENTER/1";
/// Short on purpose: a live primary answers a loopback handshake in well under a
/// millisecond, while a closed port can linger until this timeout. The role itself
/// is decided by a named mutex, so a missed port only costs the show request.
const INSTANCE_CONNECT_TIMEOUT: Duration = Duration::from_millis(50);
/// The primary stops waiting for a request quickly: a real second launch writes
/// immediately, and a stalled connection must not delay a later show request.
const INSTANCE_REQUEST_TIMEOUT: Duration = Duration::from_millis(250);
/// The second launch waits longer for the reply, so a briefly busy primary is
/// not mistaken for a foreign port and never starts a second instance.
const INSTANCE_REPLY_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Eq)]
enum InstanceRole {
    /// This process owns the named mutex and must serve show requests. `port` is the
    /// optional show channel: when every candidate port is held by something else the
    /// process is still the only instance, it just cannot be woken by a second launch.
    Primary { port: Option<u16> },
    /// Another instance owns the mutex; this process must exit at once. `port` is the
    /// channel that was asked to show the window, when one answered.
    Secondary { port: Option<u16> },
}

/// EP37: a named mutex is the authority for "am I the only instance", because it is
/// immediate, released by the kernel on crash, and cannot be taken by an unrelated
/// program that happens to hold one of the show ports. The loopback port stays as the
/// wake-up channel only. `Local\` scopes it to the logon session.
#[cfg(windows)]
mod single_instance {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            attributes: *const core::ffi::c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> *mut core::ffi::c_void;
        fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const MUTEX_NAME: &str = "Local\\TaskCenter.SingleInstance.v1";

    pub struct Guard(*mut core::ffi::c_void);

    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub enum Acquire {
        Owner(Guard),
        Taken,
        Failed,
    }

    /// `Failed` must not be treated as "another instance": the mutex could not be
    /// created at all, so refusing to start would leave the user with an app that
    /// never opens. The caller starts unguarded and says so on stderr.
    pub fn acquire() -> Acquire {
        let wide: Vec<u16> = OsStr::new(MUTEX_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateMutexW(ptr::null(), 0, wide.as_ptr());
            if handle.is_null() {
                return Acquire::Failed;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return Acquire::Taken;
            }
            Acquire::Owner(Guard(handle))
        }
    }
}

fn instance_ports() -> std::ops::RangeInclusive<u16> {
    INSTANCE_PORT_FIRST..=INSTANCE_PORT_LAST
}

/// A handshake line is accepted only when its first line, trimmed, is exactly
/// `expected`, so CRLF and a missing trailing newline are harmless while extra
/// text or a different token is not.
fn is_handshake_line(line: &str, expected: &str) -> bool {
    line.lines().next().map(str::trim) == Some(expected)
}

fn is_show_request(request: &str) -> bool {
    is_handshake_line(request, "SHOW")
}

fn is_check_request(request: &str) -> bool {
    is_handshake_line(request, "CHECK")
}

fn is_show_reply(reply: &str) -> bool {
    is_handshake_line(reply, INSTANCE_SHOW_REPLY)
}

/// Reads one handshake line byte by byte. The payload is tiny (a command word or
/// a token), so this keeps the timeout semantics of a plain `TcpStream` without a
/// buffered reader that could consume bytes meant for a later read.
fn read_handshake_line(stream: &mut TcpStream, limit: usize) -> std::io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    while line.len() < limit {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// Returns true only when an existing instance answered with our token. A port
/// held by another program, or no listener at all, yields false and must not be
/// mistaken for an existing instance.
fn notify_primary(port: u16, request: &[u8]) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = match TcpStream::connect_timeout(&address, INSTANCE_CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(_) => return false,
    };
    let _ = stream.set_read_timeout(Some(INSTANCE_REPLY_TIMEOUT));
    let _ = stream.set_write_timeout(Some(INSTANCE_REPLY_TIMEOUT));
    if stream
        .write_all(request)
        .and_then(|_| stream.flush())
        .is_err()
    {
        return false;
    }
    match read_handshake_line(&mut stream, 64) {
        Ok(reply) => is_show_reply(&reply),
        Err(_) => false,
    }
}

/// Recompute the startup due set without recording delivery. A crash or window
/// creation failure must leave these entries eligible for the next startup; the
/// visible banner acknowledges them through `record_reminder` after rendering.
fn startup_check(app: &tauri::AppHandle) -> Vec<DueReminder> {
    let Some(state) = app.try_state::<RuntimeState>() else {
        eprintln!("STARTUP_CHECK=SKIPPED reason=runtime-unavailable");
        return Vec::new();
    };
    let store = match state.store() {
        Ok(store) => store,
        Err(error) => {
            eprintln!(
                "STARTUP_CHECK=SKIPPED reason=store-unavailable code={} message={}",
                error.code, error.message
            );
            return Vec::new();
        }
    };
    let today = match local_today() {
        Ok(today) => today,
        Err(error) => {
            eprintln!(
                "STARTUP_CHECK=SKIPPED reason=date-unavailable code={} message={}",
                error.code, error.message
            );
            return Vec::new();
        }
    };
    let due = match state.check_startup_due(&store, &today) {
        Ok(due) => due,
        Err(error) => {
            eprintln!(
                "STARTUP_CHECK=FAILED code={} message={}",
                error.code, error.message
            );
            return Vec::new();
        }
    };
    if due.is_empty() {
        eprintln!("STARTUP_CHECK date={today} due=0");
        return due;
    }
    eprintln!(
        "STARTUP_CHECK date={today} due={} awaiting-visible-banner=1",
        due.len()
    );
    state.notify_system(app, store, &today, &due);
    due
}

/// EP58: tells an already-loaded page that a CHECK just surfaced reminders. A
/// hidden window shown by the wake protocol does not always receive a focus or
/// visibility event (the OS can deny foreground changes), so the page is nudged
/// through its own DOM event; the listener re-reads `startup_reminders`.
fn notify_startup_check(app: &tauri::AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    match window.eval("window.dispatchEvent(new Event('task-center:startup-check'));") {
        Ok(()) => eprintln!("STARTUP_CHECK_EVENT=1"),
        Err(error) => eprintln!("STARTUP_CHECK_EVENT_FAILED message={error}"),
    }
}

/// EP58: the CHECK branch of the wake protocol. A hidden primary that finds
/// nothing due stays hidden; showing is decided by the fresh due set, never by
/// the mere fact that another instance started. Window operations are dispatched
/// to the main thread by Tauri, so calling this from the listener thread is safe.
fn perform_startup_check(app: &tauri::AppHandle) -> bool {
    if app.get_webview_window("main").is_none() {
        eprintln!("STARTUP_CHECK=DEFERRED reason=window-not-ready");
        return false;
    }
    let due = startup_check(app);
    if due.is_empty() {
        eprintln!("STARTUP_CHECK_WINDOW=HIDDEN due=0");
        return false;
    }
    show_main_window(app);
    notify_startup_check(app);
    eprintln!("STARTUP_CHECK_WINDOW=VISIBLE due={}", due.len());
    true
}

fn serve_instance_request(mut stream: TcpStream, app: &tauri::AppHandle) {
    let _ = stream.set_read_timeout(Some(INSTANCE_REQUEST_TIMEOUT));
    let _ = stream.set_write_timeout(Some(INSTANCE_REPLY_TIMEOUT));
    let request = match read_handshake_line(&mut stream, 64) {
        Ok(request) => request,
        Err(_) => return,
    };
    let check = is_check_request(&request);
    if !check && !is_show_request(&request) {
        eprintln!("SINGLE_INSTANCE_REQUEST_IGNORED");
        return;
    }
    let replied = stream
        .write_all(INSTANCE_SHOW_REPLY.as_bytes())
        .and_then(|_| stream.flush())
        .is_ok();
    if check {
        eprintln!(
            "SINGLE_INSTANCE_CHECK_REQUESTED reply={}",
            if replied { "OK" } else { "FAILED" }
        );
        perform_startup_check(app);
    } else {
        eprintln!(
            "SINGLE_INSTANCE_SHOW_REQUESTED reply={}",
            if replied { "OK" } else { "FAILED" }
        );
        show_main_window(app);
    }
}

/// Keeps the marker port bound until the process exits; the thread is not joined
/// because the quit path ends the whole process. Window operations are dispatched
/// to the main thread, so serving from this thread is safe.
fn spawn_show_listener(listener: TcpListener, port: u16, app: tauri::AppHandle) {
    let spawned = std::thread::Builder::new()
        .name("single-instance".into())
        .spawn(move || {
            eprintln!("SINGLE_INSTANCE_LISTENING port={port}");
            for incoming in listener.incoming() {
                match incoming {
                    Ok(stream) => serve_instance_request(stream, &app),
                    Err(error) => eprintln!("SINGLE_INSTANCE_ACCEPT_FAILED message={error}"),
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("SINGLE_INSTANCE_THREAD_FAILED port={port} message={error}");
    }
}

/// EP58: `--background` is the sign-in entry's argument. Tauri passes unknown
/// arguments through, so the decision is made here before any window exists.
fn launched_in_background() -> bool {
    std::env::args_os()
        .skip(1)
        .any(|argument| argument.to_string_lossy() == "--background")
}

/// EP37: decides the role before any data directory, database or window exists,
/// so a second launch leaves no second database handle and no window behind.
/// Existing instances are searched first: a primary that is still starting has
/// already bound its port, and a stale free lower port must not split the app
/// into two primaries after a crash. EP58: a background launch (the sign-in
/// entry) sends `CHECK`, every other second launch keeps the old `SHOW`.
fn instance_role(app: &tauri::AppHandle, background: bool) -> InstanceRole {
    match single_instance::acquire() {
        single_instance::Acquire::Owner(guard) => {
            // The guard must live for the whole process, otherwise the mutex is released.
            std::mem::forget(guard);
        }
        single_instance::Acquire::Taken => {
            // Best effort: wake the instance that owns the mutex. Even if no port
            // answers we are done, because the mutex already proved it exists.
            let bytes = if background {
                INSTANCE_CHECK_REQUEST
            } else {
                INSTANCE_SHOW_REQUEST
            };
            let port = instance_ports().find(|port| notify_primary(*port, bytes));
            return InstanceRole::Secondary { port };
        }
        single_instance::Acquire::Failed => {
            eprintln!("SINGLE_INSTANCE=UNGUARDED reason=mutex-create-failed");
        }
    }
    for port in instance_ports() {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(listener) => {
                spawn_show_listener(listener, port, app.clone());
                return InstanceRole::Primary { port: Some(port) };
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                eprintln!("SINGLE_INSTANCE_PORT_FOREIGN port={port}");
            }
            Err(error) => eprintln!("SINGLE_INSTANCE_BIND_FAILED port={port} message={error}"),
        }
    }
    eprintln!("SINGLE_INSTANCE_SHOW_UNAVAILABLE reason=no-free-port");
    InstanceRole::Primary { port: None }
}

/// F8: tray icon from the icon `tauri-build` embeds in the executable
/// (`icons/icon.ico`), with the two menu items the task defines.
const MAIN_TRAY_ID: &str = "main-tray";
const MAIN_TRAY_TOOLTIP: &str = "任务中心";

/// tray-icon keeps its handle even if Explorer rejected NIM_ADD. Updating the
/// existing tooltip gives us a fresh Shell result without creating another icon.
fn tray_is_available(app: &tauri::AppHandle) -> bool {
    let Some(tray) = app.tray_by_id(MAIN_TRAY_ID) else {
        return false;
    };
    match tray.set_tooltip(Some(MAIN_TRAY_TOOLTIP)) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("TRAY_ICON_CHECK_FAILED message={error}");
            false
        }
    }
}

fn setup_tray(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "完全退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or("无法从应用资源读取托盘图标（icons/icon.ico）")?;

    TrayIconBuilder::with_id(MAIN_TRAY_ID)
        .icon(icon)
        .tooltip(MAIN_TRAY_TOOLTIP)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "quit" => request_quit(app),
            other => eprintln!("TRAY_MENU_UNKNOWN id={other}"),
        })
        .build(app)?;
    if tray_is_available(app.handle()) {
        eprintln!("TRAY_ICON=OK");
    } else {
        eprintln!("TRAY_ICON=UNAVAILABLE");
    }
    Ok(())
}

/// F8: same exit path as the tray "完全退出" item, for the settings area button.
#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    request_quit(&app);
}

/// EP58: the real Startup-folder state (never a cached preference) for the
/// settings switch. `path` is the exact file the switch would create or delete.
#[tauri::command]
fn get_startup() -> startup::StartupState {
    startup::current()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgramDiagnostics {
    executable_path: String,
    database_path: String,
    run_mode: &'static str,
    schema_version: i64,
    app_version: &'static str,
    build_epoch_seconds: u64,
}

#[tauri::command]
fn program_diagnostics(state: State<'_, RuntimeState>) -> Result<ProgramDiagnostics, TaskError> {
    let executable_path = std::env::current_exe()
        .map_err(|error| TaskError::storage("无法读取当前程序路径", error))?;
    read_program_diagnostics(
        &state.store()?,
        state.data_directory()?,
        &executable_path,
        diagnostics_run_mode(
            std::env::var_os("EP09_TEST_DATA_DIR").is_some(),
            portable_root().is_some(),
        ),
    )
}

fn diagnostics_run_mode(isolated_test: bool, portable: bool) -> &'static str {
    if isolated_test {
        "isolated-test"
    } else if portable {
        "portable"
    } else {
        "standard"
    }
}

fn read_program_diagnostics(
    store: &TaskStore,
    data_directory: &Path,
    executable_path: &Path,
    run_mode: &'static str,
) -> Result<ProgramDiagnostics, TaskError> {
    let database_path = data_directory.join(DATABASE_FILE_NAME);
    let build_epoch_seconds = option_env!("TASK_CENTER_BUILD_EPOCH")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let schema_version = store.with_connection(|connection| {
        connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(|error| TaskError::storage("无法读取当前数据库版本", error))
    })?;
    Ok(ProgramDiagnostics {
        executable_path: executable_path.to_string_lossy().into_owned(),
        database_path: database_path.to_string_lossy().into_owned(),
        run_mode,
        schema_version,
        app_version: env!("CARGO_PKG_VERSION"),
        build_epoch_seconds,
    })
}

#[tauri::command]
fn get_notification_status() -> system_reminder::NotificationStatus {
    system_reminder::notification_status()
}

#[tauri::command]
fn test_system_notification(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
) -> system_reminder::NotificationStatus {
    state.with_system_reminder_worker(
        &app,
        system_reminder::NotificationKind::SelfTest,
        |worker| {
            worker.submit_self_test();
        },
    );
    system_reminder::notification_status()
}

/// EP58: creates or removes the current user's Startup-folder entry. No registry,
/// no scheduled task and no administrator rights are involved.
#[tauri::command]
fn set_startup(enabled: bool) -> startup::StartupState {
    startup::set(enabled)
}

/// EP58: the entries the background startup check surfaced today. The check has
/// already recorded them as `shown-startup`, so `due_reminders` is empty and the
/// banner reads this list instead; it is empty outside a startup launch.
#[tauri::command]
fn startup_reminders(state: State<'_, RuntimeState>) -> Result<Vec<DueReminder>, TaskError> {
    let today = local_today()?;
    Ok(state.startup_due(&today))
}

#[tauri::command]
fn list_tasks(state: State<'_, RuntimeState>) -> Result<Vec<Task>, TaskError> {
    state.store()?.list()
}

#[derive(serde::Serialize)]
struct CodexStatus {
    running: bool,
    grants: Vec<String>,
    error: Option<String>,
    bridge_path: String,
    data_directory: String,
    bridge_available: bool,
}

#[tauri::command]
fn codex_status(state: State<'_, RuntimeState>) -> Result<CodexStatus, TaskError> {
    let data_directory = state.data_directory()?.to_string_lossy().into_owned();
    let bridge = std::env::current_exe()
        .map_err(|error| TaskError::storage("无法定位 Codex 连接程序", error))?
        .with_file_name("task-center-codex.exe");
    let running = state
        .codex_server
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .is_some();
    let retention_error = state
        .codex_retention
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .and_then(RetentionWorker::error);
    let error = retention_error.or_else(|| {
        state
            .codex_error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    });
    Ok(CodexStatus {
        running,
        grants: state.store()?.codex_grants()?,
        error,
        bridge_available: bridge.is_file(),
        bridge_path: bridge.to_string_lossy().into_owned(),
        data_directory,
    })
}

#[tauri::command]
fn set_codex_grant(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
    task_id: String,
    granted: bool,
) -> Result<(), TaskError> {
    let _guard = state
        .codex_management
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if granted {
        state.start_codex(&app)?;
    }
    state.store()?.codex_set_grant(&task_id, granted)
}

#[tauri::command]
fn reset_codex_connection(state: State<'_, RuntimeState>) -> Result<(), TaskError> {
    let _guard = state
        .codex_management
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    // Stop and join any in-flight request before revoking. The same management
    // lock prevents a concurrent grant from appearing halfway through reset.
    let server = state
        .codex_server
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .take();
    drop(server);
    state.store()?.codex_revoke_all()?;
    if let Err(message) = codex_transport::reset_credential(state.data_directory()?) {
        *state
            .codex_error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(message.clone());
        return Err(TaskError::new("CODEX_CONNECTION", message));
    }
    *state
        .codex_error
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = None;
    Ok(())
}

#[tauri::command]
fn codex_progress_events(
    state: State<'_, RuntimeState>,
) -> Result<Vec<CodexProgressEvent>, TaskError> {
    state.store()?.codex_progress_events()
}

#[tauri::command]
fn list_archived(state: State<'_, RuntimeState>) -> Result<Vec<Task>, TaskError> {
    state.store()?.list_archived()
}

#[tauri::command]
fn archive_task(
    state: State<'_, RuntimeState>,
    task_id: String,
    expected_revision: i64,
) -> Result<Task, TaskError> {
    let task = state.store()?.archive(&task_id, expected_revision)?;
    state.forget_startup_task(&task_id);
    Ok(task)
}

#[tauri::command]
fn restore_task(
    state: State<'_, RuntimeState>,
    task_id: String,
    expected_revision: i64,
) -> Result<Task, TaskError> {
    state.store()?.restore(&task_id, expected_revision)
}

#[tauri::command]
fn trash_task(
    state: State<'_, RuntimeState>,
    task_id: String,
    expected_revision: i64,
) -> Result<Task, TaskError> {
    let task = state.store()?.trash(&task_id, expected_revision)?;
    state.forget_startup_task(&task_id);
    Ok(task)
}

#[tauri::command]
fn list_trash(state: State<'_, RuntimeState>) -> Result<Vec<Task>, TaskError> {
    state.store()?.list_trash()
}

#[tauri::command]
fn find_task_creation(
    state: State<'_, RuntimeState>,
    request_key: String,
) -> Result<Option<Task>, TaskError> {
    state.store()?.find_creation(&request_key)
}

#[tauri::command]
fn create_task(
    state: State<'_, RuntimeState>,
    request_key: String,
    title: String,
    description: String,
) -> Result<Task, TaskError> {
    state.store()?.create(&request_key, &title, &description)
}

/// `snapshot` carries the values captured at Ctrl+C. It is optional so the
/// documented three-argument call still copies the source's current row.
#[tauri::command]
fn copy_task(
    state: State<'_, RuntimeState>,
    source_id: String,
    target_pool: String,
    copy_key: String,
    snapshot: Option<CopySnapshot>,
) -> Result<Task, TaskError> {
    state
        .store()?
        .copy(&source_id, &target_pool, &copy_key, snapshot.as_ref())
}

#[tauri::command]
fn edit_task(
    state: State<'_, RuntimeState>,
    id: String,
    expected_revision: i64,
    title: String,
    description: String,
) -> Result<Task, TaskError> {
    state
        .store()?
        .edit(&id, expected_revision, &title, &description)
}

#[tauri::command]
fn move_task(
    state: State<'_, RuntimeState>,
    task_id: String,
    target_pool: String,
    expected_revision: i64,
) -> Result<Task, TaskError> {
    state
        .store()?
        .move_to(&task_id, &target_pool, expected_revision)
}

/// JSON numbers reach the command as `f64`; the store only ever sees a validated
/// 0..=100 integer, so a fractional or out-of-range value is a `VALIDATION` error.
#[tauri::command]
fn set_progress(
    state: State<'_, RuntimeState>,
    task_id: String,
    expected_revision: i64,
    progress: f64,
) -> Result<Task, TaskError> {
    let progress = crate::tasks::progress_from_number(progress)?;
    let task = state
        .store()?
        .set_progress(&task_id, expected_revision, progress)?;
    if task.progress == 100 {
        state.forget_startup_task(&task_id);
    }
    Ok(task)
}

#[tauri::command]
fn create_note(
    state: State<'_, RuntimeState>,
    title: String,
    body: String,
) -> Result<Note, TaskError> {
    state.store()?.create_note(&title, &body)
}

#[tauri::command]
fn list_notes(state: State<'_, RuntimeState>) -> Result<Vec<Note>, TaskError> {
    state.store()?.list_notes()
}

/// Permanently deletes one inspiration note; task records stay untouched.
#[tauri::command]
fn delete_note(state: State<'_, RuntimeState>, note_id: String) -> Result<(), TaskError> {
    state.store()?.delete_note(&note_id)
}

// ---- EP41: planned time blocks -------------------------------------------------

/// Every block of one task, earliest first.
#[tauri::command]
fn list_blocks(
    state: State<'_, RuntimeState>,
    task_id: String,
) -> Result<Vec<TaskBlock>, TaskError> {
    state.store()?.list_blocks(&task_id)
}

/// Blocks starting inside an inclusive `YYYY-MM-DD` window.
#[tauri::command]
fn list_blocks_range(
    state: State<'_, RuntimeState>,
    start_date: String,
    end_date: String,
) -> Result<Vec<TaskBlock>, TaskError> {
    state.store()?.list_blocks_range(&start_date, &end_date)
}

#[derive(serde::Serialize)]
struct PlannedPromptRead {
    items: Vec<PlannedPrompt>,
    settled: bool,
}

fn prompt_window_visible(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("main")
        .map(|window| {
            window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
        })
        .unwrap_or(false)
}

fn require_current_prompt_date(date: &str) -> Result<(), TaskError> {
    if local_today()? != date {
        return Err(TaskError::new(
            "DATE_CHANGED",
            "日期已经变化，请重新查看今日安排。",
        ));
    }
    Ok(())
}

#[tauri::command]
fn planned_prompts(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
    date: String,
) -> Result<PlannedPromptRead, TaskError> {
    require_current_prompt_date(&date)?;
    if !prompt_window_visible(&app) {
        return Ok(PlannedPromptRead {
            items: Vec::new(),
            settled: false,
        });
    }
    let store = state.store()?;
    // Midnight settlement precedes deciding which tasks are still in todo.
    let settlement = store.settle(&date)?;
    let items = store.planned_prompts(&date)?;
    Ok(PlannedPromptRead {
        items,
        settled: settlement.outcome != "skipped",
    })
}

#[tauri::command]
fn resolve_planned_prompt(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
    task_id: String,
    date: String,
    expected_revision: i64,
    outcome: String,
) -> Result<Task, TaskError> {
    require_current_prompt_date(&date)?;
    if !prompt_window_visible(&app) {
        return Err(TaskError::new(
            "REMINDER_NOT_VISIBLE",
            "计划提示窗口已隐藏，请重新打开后处理。",
        ));
    }
    state
        .store()?
        .resolve_planned_prompt(&task_id, &date, expected_revision, &outcome)
}

#[tauri::command]
fn inspect_schedule_time(value: String) -> Result<LocalTimeInspection, TaskError> {
    local_time::inspect_local(&value)
}

#[tauri::command]
fn preview_schedule_end(
    start_at: String,
    start_occurrence: Option<String>,
    elapsed_minutes: i64,
    expected_zone: String,
) -> Result<ScheduleProjection, TaskError> {
    local_time::preview_local(
        &start_at,
        start_occurrence.as_deref(),
        elapsed_minutes,
        &expected_zone,
    )
}

#[tauri::command]
fn schedule_time_zone() -> Result<String, TaskError> {
    local_time::current_zone_key()
}

#[tauri::command]
fn create_block(
    state: State<'_, RuntimeState>,
    task_id: String,
    start_at: String,
    end_at: String,
    creation_key: String,
    start_occurrence: Option<String>,
    end_occurrence: Option<String>,
    expected_zone: Option<String>,
) -> Result<TaskBlock, TaskError> {
    state.store()?.create_block_with_time(
        &task_id,
        &start_at,
        &end_at,
        &creation_key,
        start_occurrence.as_deref(),
        end_occurrence.as_deref(),
        expected_zone.as_deref(),
    )
}

#[tauri::command]
fn update_block(
    state: State<'_, RuntimeState>,
    id: String,
    start_at: String,
    end_at: String,
    expected_revision: i64,
    start_occurrence: Option<String>,
    end_occurrence: Option<String>,
    expected_zone: Option<String>,
    preserve_duration: Option<bool>,
) -> Result<TaskBlock, TaskError> {
    state.store()?.update_block_with_time(
        &id,
        &start_at,
        &end_at,
        expected_revision,
        start_occurrence.as_deref(),
        end_occurrence.as_deref(),
        expected_zone.as_deref(),
        preserve_duration.unwrap_or(false),
    )
}

#[tauri::command]
fn delete_block(
    state: State<'_, RuntimeState>,
    id: String,
    expected_revision: i64,
) -> Result<(), TaskError> {
    state.store()?.delete_block(&id, expected_revision)
}

#[tauri::command]
fn remove_task_blocks_from_beijing_day(
    state: State<'_, RuntimeState>,
    task_id: String,
    date: String,
    expected_zone: String,
) -> Result<usize, TaskError> {
    state
        .store()?
        .remove_blocks_from_beijing_day(&task_id, &date, &expected_zone)
}

// ---- EP48: deadline dates ------------------------------------------------------

/// Every task that carries a deadline date.
#[tauri::command]
fn list_deadlines(state: State<'_, RuntimeState>) -> Result<Vec<Deadline>, TaskError> {
    state.store()?.list_deadlines()
}

/// `date` is a local `YYYY-MM-DD`; the store validates it and rejects a missing task.
#[tauri::command]
fn set_deadline(
    state: State<'_, RuntimeState>,
    task_id: String,
    date: String,
) -> Result<Deadline, TaskError> {
    let deadline = state.store()?.set_deadline(&task_id, &date)?;
    state.forget_startup_task(&task_id);
    Ok(deadline)
}

#[tauri::command]
fn clear_deadline(state: State<'_, RuntimeState>, task_id: String) -> Result<(), TaskError> {
    state.store()?.clear_deadline(&task_id)?;
    state.forget_startup_task(&task_id);
    Ok(())
}

// ---- EP56: F11 reminder data layer ---------------------------------------------

/// `mode` is A, B or C; anything else is a `VALIDATION` error and nothing is written.
#[tauri::command]
fn set_reminder_mode(
    state: State<'_, RuntimeState>,
    task_id: String,
    mode: String,
) -> Result<ReminderState, TaskError> {
    let reminder = state.store()?.set_reminder_mode(&task_id, &mode)?;
    state.forget_startup_task(&task_id);
    Ok(reminder)
}

#[tauri::command]
fn list_reminder_modes(state: State<'_, RuntimeState>) -> Result<Vec<ReminderState>, TaskError> {
    state.store()?.list_reminder_modes()
}

#[tauri::command]
fn list_reminder_events(state: State<'_, RuntimeState>) -> Result<Vec<ReminderEvent>, TaskError> {
    state.store()?.list_reminder_events()
}

/// `today` is a local `YYYY-MM-DD`; the store rejects a malformed one instead of
/// guessing a date. Nothing fires on the deadline day itself or after it.
#[tauri::command]
fn due_reminders(
    state: State<'_, RuntimeState>,
    today: String,
) -> Result<Vec<DueReminder>, TaskError> {
    state.store()?.due_reminders(&today)
}

/// `due_date` and `fired_on` are local `YYYY-MM-DD`; a repeated call for the same
/// natural key returns the existing event instead of writing a second one.
#[tauri::command]
fn record_reminder(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
    task_id: String,
    due_date: String,
    fired_on: String,
    outcome: String,
    expected_mode: String,
) -> Result<ReminderEvent, TaskError> {
    // The frontend reports `delivered` only after painting the in-app banner.
    // A hidden or minimized window cannot establish that it was presented.
    if outcome == "delivered" {
        let presentable = app
            .get_webview_window("main")
            .map(|window| {
                window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
            })
            .unwrap_or(false);
        if !presentable {
            return Err(TaskError::new(
                "REMINDER_NOT_VISIBLE",
                "提醒窗口尚未显示，将在下次打开时重试。",
            ));
        }
    }
    let startup = outcome == "delivered"
        && state.startup_due(&fired_on).iter().any(|reminder| {
            reminder.task_id == task_id
                && reminder.due_date == due_date
                && reminder.mode.as_str() == expected_mode
        });
    let recorded_outcome = if startup {
        "shown-startup"
    } else {
        outcome.as_str()
    };
    state.store()?.record_reminder(
        &task_id,
        &due_date,
        &fired_on,
        recorded_outcome,
        &expected_mode,
    )
}

/// D2: the note is removed in the same transaction that creates the task.
#[tauri::command]
fn convert_note_to_task(
    state: State<'_, RuntimeState>,
    note_id: String,
    conversion_key: String,
) -> Result<Task, TaskError> {
    state
        .store()?
        .convert_note_to_task(&note_id, &conversion_key)
}

/// D7: the task becomes a read-only conversion record; the note is the inspiration.
#[tauri::command]
fn convert_task_to_note(
    state: State<'_, RuntimeState>,
    task_id: String,
    conversion_key: String,
) -> Result<Note, TaskError> {
    let note = state
        .store()?
        .convert_task_to_note(&task_id, &conversion_key)?;
    state.forget_startup_task(&task_id);
    Ok(note)
}

#[tauri::command]
fn list_converted(state: State<'_, RuntimeState>) -> Result<Vec<Task>, TaskError> {
    state.store()?.list_converted()
}

/// EP25: the same settlement the startup path runs, exposed for the tests and for
/// a manual re-run. `today` must be a valid `YYYY-MM-DD` local date; a malformed
/// value is `VALIDATION` and the store still refuses a date it already processed.
#[tauri::command]
fn settle_now(state: State<'_, RuntimeState>, today: String) -> Result<Settlement, TaskError> {
    state.store()?.settle(&today)
}

#[tauri::command]
fn save_study_session(
    state: State<'_, RuntimeState>,
    session: StudySession,
) -> Result<(), TaskError> {
    study_timer::save_study_session(&state.store()?, session)
}

#[tauri::command]
fn get_review(
    state: State<'_, RuntimeState>,
    date: String,
    period: String,
) -> Result<ReviewReport, TaskError> {
    review::review(&state.store()?, &date, &period)
}

#[tauri::command]
fn export_review(
    state: State<'_, RuntimeState>,
    date: String,
    period: String,
) -> Result<String, TaskError> {
    let path = review::export_review(&state.store()?, state.data_directory()?, &date, &period)?;
    Ok(review_export_path(&path))
}

fn review_export_path(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix("UNC\\") {
            Some(network_path) => format!(r"\\{}", network_path),
            None => rest.to_string(),
        },
        None => text,
    }
}

#[tauri::command]
fn open_review_exports_folder(state: State<'_, RuntimeState>) -> Result<(), TaskError> {
    let path = review::exports_directory(state.data_directory()?)?;
    std::process::Command::new("explorer.exe")
        .arg(review_export_path(&path))
        .spawn()
        .map_err(|error| {
            TaskError::storage("无法打开复盘导出目录，请按显示的完整路径查看", error)
        })?;
    Ok(())
}

#[tauri::command]
fn study_day(state: State<'_, RuntimeState>, date: String) -> Result<StudyDay, TaskError> {
    study_timer::study_day(&state.store()?, &date)
}

#[tauri::command]
fn delete_study_session(state: State<'_, RuntimeState>, id: String) -> Result<(), TaskError> {
    study_timer::delete_study_session(&state.store()?, &id)
}

#[tauri::command]
fn study_trend(
    state: State<'_, RuntimeState>,
    end_date: String,
    day_count: i64,
) -> Result<StudyTrend, TaskError> {
    study_timer::study_trend(&state.store()?, &end_date, day_count)
}

#[tauri::command]
fn manual_study_session(
    state: State<'_, RuntimeState>,
    id: String,
    started_at_ms: i64,
    ended_at_ms: i64,
    note: Option<String>,
) -> Result<StudySession, TaskError> {
    study_timer::manual_study_session(&state.store()?, &id, started_at_ms, ended_at_ms, note)
}

#[tauri::command]
fn edit_study_session(
    state: State<'_, RuntimeState>,
    id: String,
    started_at_ms: i64,
    ended_at_ms: i64,
    note: Option<String>,
) -> Result<StudySession, TaskError> {
    study_timer::edit_study_session(&state.store()?, &id, started_at_ms, ended_at_ms, note)
}

#[tauri::command]
fn start_active_study_stopwatch(
    state: State<'_, RuntimeState>,
    session_id: String,
    started_at_ms: i64,
    now_ms: i64,
) -> Result<ActiveStudyStopwatch, TaskError> {
    study_timer::start_active_stopwatch(&state.store()?, &session_id, started_at_ms, now_ms)
}

#[tauri::command]
fn heartbeat_active_study_stopwatch(
    state: State<'_, RuntimeState>,
    session_id: String,
    now_ms: i64,
) -> Result<ActiveStudyStopwatch, TaskError> {
    study_timer::heartbeat_active_stopwatch(&state.store()?, &session_id, now_ms)
}

#[tauri::command]
fn active_study_stopwatch(
    state: State<'_, RuntimeState>,
) -> Result<Option<ActiveStudyStopwatch>, TaskError> {
    study_timer::active_stopwatch(&state.store()?)
}

#[tauri::command]
fn clear_active_study_stopwatch(
    state: State<'_, RuntimeState>,
    session_id: String,
) -> Result<(), TaskError> {
    study_timer::clear_active_stopwatch(&state.store()?, &session_id)
}

#[tauri::command]
fn settle_active_study_stopwatch(
    state: State<'_, RuntimeState>,
    session_id: String,
) -> Result<Option<StudySession>, TaskError> {
    study_timer::settle_active_stopwatch(&state.store()?, &session_id)
}

#[tauri::command]
fn stop_active_study_stopwatch(
    state: State<'_, RuntimeState>,
    session_id: String,
    ended_at_ms: i64,
) -> Result<Option<StudySession>, TaskError> {
    study_timer::stop_active_stopwatch(&state.store()?, &session_id, ended_at_ms)
}

#[tauri::command]
fn notify_study_complete(
    state: State<'_, RuntimeState>,
    app: tauri::AppHandle,
    target_seconds: i64,
) -> Result<(), TaskError> {
    study_timer::validate_target_seconds(target_seconds)?;
    if app.state::<ShutdownState>().is_quitting() {
        return Ok(());
    }
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    if matches!(window.is_visible(), Ok(false))
        || matches!(window.is_minimized(), Ok(true))
        || matches!(window.is_focused(), Ok(false))
    {
        state.with_system_reminder_worker(
            &app,
            system_reminder::NotificationKind::StudyBreak,
            |worker| worker.submit_study_completion(target_seconds),
        );
    }
    Ok(())
}

/// F7: consistent snapshot of the whole database to a path the user picked. An
/// existing file is refused rather than overwritten.
#[tauri::command]
fn create_backup(
    state: State<'_, RuntimeState>,
    dest_path: String,
) -> Result<BackupSummary, TaskError> {
    let directory = state.data_directory()?.to_path_buf();
    backup::create_backup(&directory, Path::new(&dest_path))
}

/// F7: read-only validation of a candidate backup, with no side effect on any file.
#[tauri::command]
fn inspect_backup(path: String) -> Result<BackupInspection, TaskError> {
    backup::inspect_backup(Path::new(&path))
}

/// F7: point-in-time replacement. The current database is copied aside first, and
/// the store is reopened on the restored file before the report is returned.
#[tauri::command]
fn restore_backup(
    state: State<'_, RuntimeState>,
    path: String,
) -> Result<RestoreReport, TaskError> {
    let directory = state.data_directory()?.to_path_buf();
    let report = backup::restore_backup(&directory, Path::new(&path))?;
    state.reopen();
    state.clear_startup_due();
    Ok(report)
}

/// EP31: portable mode keeps its files next to the executable, so a copy of the
/// folder carries the data with it. `portable.marker` beside the exe, or
/// `EP09_PORTABLE=1`, selects it; the test/run overrides below still win so
/// automated runs stay isolated.
fn portable_root() -> Option<PathBuf> {
    if std::env::var("EP09_PORTABLE").ok().as_deref() == Some("1") {
        return std::env::current_exe()
            .ok()?
            .parent()
            .map(Path::to_path_buf);
    }
    let exe = std::env::current_exe().ok()?;
    let directory = exe.parent()?;
    if directory.join("portable.marker").is_file() {
        Some(directory.to_path_buf())
    } else {
        None
    }
}

fn runtime_directory() -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = std::env::var_os("EP09_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !path.is_dir() {
            return Err("EP09_RUNTIME_DIR 必须是已存在的绝对目录".into());
        }
        return Ok(fs::canonicalize(path)?);
    }
    // EP31: the default runtime directory lives under %TEMP%, which the local
    // security software blocks for this unsigned executable. Portable mode
    // therefore keeps the WebView2 cache beside the exe as well.
    if let Some(root) = portable_root() {
        let directory = root.join("cache");
        fs::create_dir_all(&directory)?;
        let resolved = fs::canonicalize(&directory)?;
        eprintln!("RUNTIME_MODE=portable RUNTIME_DIR={}", resolved.display());
        return Ok(resolved);
    }
    let temp = std::env::temp_dir();
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    for sequence in 0..5 {
        let directory = temp.join(format!(
            "task-center-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        match fs::create_dir(&directory) {
            Ok(()) => return Ok(fs::canonicalize(directory)?),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err("无法创建独立窗口缓存目录".into())
}

fn isolated_subdirectory(root: &Path, name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let directory = root.join(name);
    fs::create_dir_all(&directory)?;
    let resolved = fs::canonicalize(&directory)?;
    if !resolved.starts_with(root) {
        return Err(format!("{name} 目录位于运行目录之外").into());
    }
    Ok(resolved)
}

fn data_directory(app: &tauri::App) -> Result<PathBuf, TaskError> {
    if let Some(path) = std::env::var_os("EP09_TEST_DATA_DIR") {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !path.is_dir() {
            return Err(TaskError::new(
                "STORAGE",
                "EP09_TEST_DATA_DIR 必须是已存在的绝对隔离目录。",
            ));
        }
        let path =
            fs::canonicalize(path).map_err(|e| TaskError::storage("无法访问隔离数据目录", e))?;
        eprintln!("DATA_MODE=isolated-test DATA_DIR={}", path.display());
        return Ok(path);
    }
    // EP31: portable mode puts the database under <exe dir>\data. The directory
    // is created on every start, so a fresh unpack works without setup.
    if let Some(root) = portable_root() {
        let path = root.join("data");
        eprintln!("DATA_MODE=portable DATA_DIR={}", path.display());
        fs::create_dir_all(&path).map_err(|e| {
            TaskError::storage(
                &format!("无法创建便携数据目录 {}：{}", path.display(), e),
                e,
            )
        })?;
        return fs::canonicalize(&path).map_err(|e| TaskError::storage("无法访问便携数据目录", e));
    }
    let path = app
        .path()
        .app_local_data_dir()
        .map_err(|e| TaskError::storage("无法确定本机数据目录", e))?;
    eprintln!("DATA_DIR={}", path.display());
    fs::create_dir_all(&path).map_err(|e| {
        TaskError::storage(
            &format!("无法创建本机数据目录 {}：{}", path.display(), e),
            e,
        )
    })?;
    fs::canonicalize(&path).map_err(|e| TaskError::storage("无法访问本机数据目录", e))
}

pub fn builder() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .setup(|app| {
            let background = launched_in_background();
            // EP37: run before runtime_directory/data_directory so a second launch
            // never creates directories, opens SQLite or builds a window.
            let role_started = std::time::Instant::now();
            match instance_role(app.handle(), background) {
                InstanceRole::Primary { port } => match port {
                    Some(port) => eprintln!("SINGLE_INSTANCE=PRIMARY port={port} background={} elapsed_ms={}", if background { 1 } else { 0 }, role_started.elapsed().as_millis()),
                    None => eprintln!("SINGLE_INSTANCE=PRIMARY port=none background={} elapsed_ms={}", if background { 1 } else { 0 }, role_started.elapsed().as_millis()),
                },
                InstanceRole::Secondary { port } => {
                    match port {
                        Some(port) => eprintln!(
                            "SINGLE_INSTANCE=SECONDARY port={port} request={} elapsed_ms={}",
                            if background { "CHECK" } else { "SHOW" }, role_started.elapsed().as_millis(),
                        ),
                        None => eprintln!(
                            "SINGLE_INSTANCE=SECONDARY port=none request={} elapsed_ms={}",
                            if background { "CHECK" } else { "SHOW" }, role_started.elapsed().as_millis(),
                        ),
                    }
                    std::process::exit(0);
                }
            }
            let runtime = runtime_directory()?;
            let webview = isolated_subdirectory(&runtime, "webview")?;
            let directory = data_directory(app);
            let store = match &directory {
                Ok(path) => TaskStore::open_at(path),
                Err(error) => Err(error.clone()),
            };
            // EP25: settle before the window exists, so the first list_tasks already
            // returns the settled pools. A failure must not keep the window from
            // opening (the tasks simply stay where they are and the next launch or a
            // manual settle_now retries); the error goes to stderr instead.
            if let Ok(store) = &store {
                match local_today().and_then(|today| store.settle(&today)) {
                    Ok(settlement) => eprintln!(
                        "SETTLEMENT date={} outcome={} previous={:?} moved={} kept={} missed_days={}",
                        settlement.date, settlement.outcome, settlement.previous_date,
                        settlement.moved, settlement.kept, settlement.missed_days,
                    ),
                    Err(error) => eprintln!("SETTLEMENT_FAILED code={} message={}", error.code, error.message),
                }
            }
            // F7: the backup commands need the data directory even when the store
            // could not be opened - that is exactly when a restore is the way out.
            let (retention, retention_error) = match store.as_ref() {
                Ok(store) => match codex_transport::start_retention(store.clone()) {
                    Ok(worker) => (Some(worker), None),
                    Err(error) => { eprintln!("CODEX_RETENTION_START_FAILED message={error}"); (None, Some(error)) }
                },
                Err(_) => (None, None),
            };
            app.manage(RuntimeState {
                store: RwLock::new(store),
                data_directory: directory,
                startup: RwLock::new(None),
                codex_server: Mutex::new(None),
                codex_error: Mutex::new(retention_error),
                codex_retention: Mutex::new(retention),
                codex_management: Mutex::new(()),
                system_reminders: Mutex::new(None),
            });
            {
                let state = app.state::<RuntimeState>();
                if let Ok(directory) = state.data_directory() {
                    match codex_transport::is_configured(directory) {
                        Ok(true) => { let _ = state.start_codex(app.handle()); }
                        Ok(false) => {}
                        Err(message) => {
                            *state.codex_error.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(message);
                        }
                    }
                }
            }
            // F8: managed before the window exists, so the close handler can always read it.
            app.manage(ShutdownState::new());
            // EP58: the login entry starts with `--background`. The check runs before
            // the window is built, so a run with nothing due never flashes a window;
            // the entries it surfaced are kept for the banner the frontend reads.
            let startup_due = if background { startup_check(app.handle()) } else { Vec::new() };
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("任务中心")
                .inner_size(1000.0, 680.0)
                .min_inner_size(700.0, 500.0)
                .data_directory(webview)
                .visible(!background || !startup_due.is_empty())
                .build()?;
            if background {
                eprintln!(
                    "STARTUP_WINDOW due={} visible={}",
                    startup_due.len(), if startup_due.is_empty() { 0 } else { 1 },
                );
                if startup_due.is_empty() {
                    // `visible(false)` alone is not always enough on Windows: WebView2
                    // can make the host window visible while it initializes. Hide again
                    // after the build so a quiet sign-in stays quiet; the tray item and
                    // a CHECK with something due can still show it later.
                    match window.hide() {
                        Ok(()) => eprintln!("STARTUP_WINDOW_HIDDEN=1"),
                        Err(error) => eprintln!("STARTUP_WINDOW_HIDE_FAILED message={error}"),
                    }
                } else {
                    // Bring forward the in-app carrier. The page's first read can
                    // still use `startup_reminders` if this event fires before mount.
                    show_main_window(app.handle());
                    notify_startup_check(app.handle());
                }
            }
            // F8: the X button hides to the tray; only the shared quit path lets the
            // close through. Hiding keeps the webview and its in-memory state alive.
            let app_handle = app.handle().clone();
            let window_for_close = window.clone();
            window.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if app_handle.state::<ShutdownState>().is_quitting() {
                        eprintln!("WINDOW_CLOSE_ALLOWED=QUIT");
                        return;
                    }
                    api.prevent_close();
                    if !tray_is_available(&app_handle) {
                        // If there is no usable tray entry, keep a taskbar route
                        // back to the still-running app instead of hiding it.
                        let _ = window_for_close.eval("window.dispatchEvent(new Event('task-center:tray-unavailable'));");
                        if let Err(error) = window_for_close.minimize() {
                            eprintln!("WINDOW_MINIMIZE_FAILED message={error}");
                        } else {
                            eprintln!("WINDOW_CLOSE_INTERCEPTED=MINIMIZED");
                        }
                    } else if let Err(error) = window_for_close.hide() {
                        eprintln!("WINDOW_HIDE_FAILED message={error}");
                    } else {
                        let _ = window_for_close.eval("window.dispatchEvent(new Event('task-center:tray-available'));");
                        eprintln!("WINDOW_CLOSE_INTERCEPTED=HIDDEN");
                    }
                }
            });
            setup_tray(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_tasks, list_archived, archive_task, restore_task, trash_task, list_trash, find_task_creation,
            codex_status, set_codex_grant, reset_codex_connection, codex_progress_events,
            create_task, copy_task, edit_task, move_task, set_progress,
            create_note, list_notes, delete_note, convert_note_to_task, convert_task_to_note, list_converted,
            list_blocks, list_blocks_range, planned_prompts, resolve_planned_prompt, inspect_schedule_time, preview_schedule_end, schedule_time_zone, create_block, update_block, delete_block, remove_task_blocks_from_beijing_day,
            list_deadlines, set_deadline, clear_deadline,
            set_reminder_mode, list_reminder_modes, list_reminder_events, due_reminders, record_reminder,
            settle_now,
            save_study_session, study_day, delete_study_session, notify_study_complete, study_trend, manual_study_session, edit_study_session,
            start_active_study_stopwatch, heartbeat_active_study_stopwatch, active_study_stopwatch,
            clear_active_study_stopwatch, settle_active_study_stopwatch, stop_active_study_stopwatch,
            get_review, export_review, open_review_exports_folder,
            create_backup, inspect_backup, restore_backup,
            get_startup, set_startup, startup_reminders, program_diagnostics, get_notification_status, test_system_notification,
            quit_app,
        ])
}

#[cfg(test)]
mod program_diagnostics_tests {
    use super::*;

    #[test]
    fn diagnostics_reports_actual_paths_schema_and_build_without_writes() {
        let parent = PathBuf::from(
            std::env::var_os("EP09_TEST_DIR").expect("isolated test directory required"),
        );
        assert!(parent.is_absolute() && parent.is_dir());
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = parent.join(format!("diagnostics-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        store
            .with_connection(|connection| {
                connection
                    .pragma_update(None, "query_only", true)
                    .map_err(|error| TaskError::storage("设置只读验证失败", error))
            })
            .unwrap();
        let executable = std::env::current_exe().unwrap();
        let result =
            read_program_diagnostics(&store, &directory, &executable, "isolated-test").unwrap();
        assert_eq!(result.executable_path, executable.to_string_lossy());
        assert_eq!(
            result.database_path,
            directory.join(DATABASE_FILE_NAME).to_string_lossy()
        );
        assert_eq!(result.schema_version, SCHEMA_VERSION);
        assert_eq!(result.app_version, env!("CARGO_PKG_VERSION"));
        assert!(result.build_epoch_seconds > 0);
        let json = serde_json::to_value(result).unwrap();
        assert_eq!(json["runMode"], "isolated-test");
        assert!(json["executablePath"].is_string());
        assert!(json["databasePath"].is_string());
        assert!(json["schemaVersion"].is_number());
        assert!(json["buildEpochSeconds"].is_number());
    }

    #[test]
    fn diagnostics_mode_matches_data_directory_priority() {
        assert_eq!(diagnostics_run_mode(true, true), "isolated-test");
        assert_eq!(diagnostics_run_mode(true, false), "isolated-test");
        assert_eq!(diagnostics_run_mode(false, true), "portable");
        assert_eq!(diagnostics_run_mode(false, false), "standard");
    }
}

#[cfg(test)]
mod reminder_stop_tests {
    use super::*;
    use std::{env, sync::Barrier, thread};

    #[test]
    fn reminder_stop_cache_does_not_keep_a_concurrently_completed_task() {
        let parent =
            PathBuf::from(env::var_os("EP09_TEST_DIR").expect("isolated test directory required"));
        assert!(parent.is_absolute() && parent.is_dir());
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = parent.join(format!("reminder-stop-{}-{unique}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        let state = Arc::new(RuntimeState {
            store: RwLock::new(Ok(store.clone())),
            data_directory: Ok(directory),
            startup: RwLock::new(None),
            codex_server: Mutex::new(None),
            codex_error: Mutex::new(None),
            codex_retention: Mutex::new(None),
            codex_management: Mutex::new(()),
            system_reminders: Mutex::new(None),
        });
        for index in 0..8 {
            let task = store
                .create(&format!("reminder-stop-{index}"), "缓存并发", "")
                .unwrap();
            store.set_deadline(&task.id, "2026-11-03").unwrap();
            store.set_reminder_mode(&task.id, "A").unwrap();
            let barrier = Arc::new(Barrier::new(3));
            let read_state = Arc::clone(&state);
            let read_store = store.clone();
            let read_barrier = Arc::clone(&barrier);
            let read = thread::spawn(move || {
                read_barrier.wait();
                read_state
                    .check_startup_due(&read_store, "2026-11-01")
                    .unwrap();
            });
            let write_state = Arc::clone(&state);
            let write_store = store.clone();
            let write_barrier = Arc::clone(&barrier);
            let id = task.id.clone();
            let revision = task.revision;
            let write = thread::spawn(move || {
                write_barrier.wait();
                write_store.set_progress(&id, revision, 100).unwrap();
                write_state.forget_startup_task(&id);
            });
            barrier.wait();
            read.join().unwrap();
            write.join().unwrap();
            assert!(state
                .startup_due("2026-11-01")
                .iter()
                .all(|item| item.task_id != task.id));
        }
    }
}

#[cfg(test)]
mod single_instance_tests {
    use super::*;

    #[test]
    fn named_mutex_allows_exactly_one_owner() {
        match single_instance::acquire() {
            single_instance::Acquire::Owner(guard) => {
                assert!(
                    matches!(single_instance::acquire(), single_instance::Acquire::Taken),
                    "a second owner must be refused"
                );
                drop(guard);
            }
            single_instance::Acquire::Taken => {
                assert!(matches!(
                    single_instance::acquire(),
                    single_instance::Acquire::Taken
                ));
            }
            single_instance::Acquire::Failed => {
                panic!("mutex creation failed in the test environment")
            }
        }
    }

    #[test]
    fn marker_ports_are_the_documented_fixed_range() {
        let ports: Vec<u16> = instance_ports().collect();
        assert_eq!(ports.len(), 10);
        assert_eq!(ports.first(), Some(&47654));
        assert_eq!(ports.last(), Some(&47663));
    }

    #[test]
    fn show_request_requires_the_exact_command_word() {
        for accepted in ["SHOW\n", "SHOW", "SHOW\r\n", "  SHOW  \n"] {
            assert!(
                is_show_request(accepted),
                "expected {accepted:?} to be a show request"
            );
        }
        for rejected in ["", "\n", "show\n", "SHOWS\n", "SHOW NOW\n", "NO-SHOW\n"] {
            assert!(
                !is_show_request(rejected),
                "expected {rejected:?} not to be a show request"
            );
        }
    }

    #[test]
    fn show_reply_requires_our_token() {
        for accepted in ["TASK-CENTER/1\n", "TASK-CENTER/1", " TASK-CENTER/1\r\n"] {
            assert!(
                is_show_reply(accepted),
                "expected {accepted:?} to be our reply"
            );
        }
        for rejected in ["", "TASK-CENTER/2\n", "TASK-CENTER\n", "OK\n"] {
            assert!(
                !is_show_reply(rejected),
                "expected {rejected:?} not to be our reply"
            );
        }
    }

    #[test]
    fn check_request_requires_the_exact_command_word() {
        for accepted in ["CHECK\n", "CHECK", "CHECK\r\n", "  CHECK  \n"] {
            assert!(
                is_check_request(accepted),
                "expected {accepted:?} to be a check request"
            );
        }
        for rejected in ["", "\n", "check\n", "CHECKS\n", "CHECK NOW\n", "SHOW\n"] {
            assert!(
                !is_check_request(rejected),
                "expected {rejected:?} not to be a check request"
            );
        }
        assert!(!is_show_request("CHECK\n"));
    }

    fn local_listener() -> (TcpListener, u16) {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ephemeral loopback port");
        let port = listener.local_addr().expect("listener address").port();
        (listener, port)
    }

    #[test]
    fn notify_primary_exits_only_after_our_handshake() {
        let (listener, port) = local_listener();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept probe");
            let request = read_handshake_line(&mut stream, 64).expect("read show request");
            assert!(is_show_request(&request));
            stream
                .write_all(INSTANCE_SHOW_REPLY.as_bytes())
                .expect("write reply");
            stream.flush().expect("flush reply");
        });
        assert!(notify_primary(port, INSTANCE_SHOW_REQUEST));
        server.join().unwrap();
    }

    #[test]
    fn check_notify_sends_check_and_accepts_the_same_reply() {
        let (listener, port) = local_listener();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept probe");
            let request = read_handshake_line(&mut stream, 64).expect("read check request");
            assert!(is_check_request(&request));
            stream
                .write_all(INSTANCE_SHOW_REPLY.as_bytes())
                .expect("write reply");
            stream.flush().expect("flush reply");
        });
        assert!(notify_primary(port, INSTANCE_CHECK_REQUEST));
        server.join().unwrap();
    }

    #[test]
    fn foreign_listener_is_not_treated_as_an_instance() {
        let (listener, port) = local_listener();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept probe");
            let _ = read_handshake_line(&mut stream, 64);
            stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                .expect("write foreign reply");
            stream.flush().expect("flush foreign reply");
        });
        assert!(!notify_primary(port, INSTANCE_SHOW_REQUEST));
        server.join().unwrap();
    }

    #[test]
    fn silent_listener_is_not_treated_as_an_instance() {
        let (listener, port) = local_listener();
        let hold = INSTANCE_REPLY_TIMEOUT + Duration::from_millis(300);
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().expect("accept probe");
            std::thread::sleep(hold);
        });
        assert!(!notify_primary(port, INSTANCE_SHOW_REQUEST));
        server.join().unwrap();
    }

    #[test]
    fn closed_port_is_not_treated_as_an_instance() {
        let (listener, port) = local_listener();
        drop(listener);
        assert!(!notify_primary(port, INSTANCE_SHOW_REQUEST));
    }
}
