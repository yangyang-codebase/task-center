//! The Windows carrier never writes reminder delivery records. The visible
//! in-app banner remains the acknowledgement boundary, including crash retry.
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

use crate::tasks::{local_today, DueReminder, TaskStore};

struct Message {
    title: String,
    body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NotificationState {
    Confirmed,
    ExplicitFailure,
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum NotificationKind {
    Deadline,
    StudyBreak,
    SelfTest,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NotificationStatus {
    pub(super) state: Option<NotificationState>,
    pub(super) kind: Option<NotificationKind>,
    pub(super) attempted_at_ms: Option<i64>,
    pub(super) updated_at_ms: Option<i64>,
    pub(super) reason: Option<String>,
}

#[derive(Default)]
struct NotificationTracker {
    sequence: u64,
    latest: NotificationStatus,
}

impl NotificationTracker {
    fn begin(&mut self, kind: NotificationKind, now_ms: i64) -> u64 {
        self.sequence = self.sequence.wrapping_add(1).max(1);
        self.latest = NotificationStatus {
            state: Some(NotificationState::Unconfirmed),
            kind: Some(kind),
            attempted_at_ms: Some(now_ms),
            updated_at_ms: Some(now_ms),
            reason: Some("已提交系统通知，尚未收到 Windows 的显示确认。".into()),
        };
        self.sequence
    }

    fn confirm(&mut self, sequence: u64, now_ms: i64) {
        if sequence != self.sequence || self.latest.state != Some(NotificationState::Unconfirmed) {
            return;
        }
        self.latest.state = Some(NotificationState::Confirmed);
        self.latest.updated_at_ms = Some(now_ms);
        self.latest.reason = Some("Windows 已明确返回通知显示事件。".into());
    }

    fn fail(&mut self, sequence: u64, reason: &str, now_ms: i64) {
        if sequence != self.sequence || self.latest.state != Some(NotificationState::Unconfirmed) {
            return;
        }
        self.latest.state = Some(NotificationState::ExplicitFailure);
        self.latest.updated_at_ms = Some(now_ms);
        self.latest.reason = Some(
            reason
                .chars()
                .map(|character| {
                    if character.is_control() {
                        ' '
                    } else {
                        character
                    }
                })
                .take(500)
                .collect(),
        );
    }
}

fn tracker() -> &'static Mutex<NotificationTracker> {
    static STATUS: OnceLock<Mutex<NotificationTracker>> = OnceLock::new();
    STATUS.get_or_init(|| Mutex::new(NotificationTracker::default()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

pub(super) fn notification_status() -> NotificationStatus {
    tracker()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .latest
        .clone()
}

fn begin_attempt(kind: NotificationKind) -> u64 {
    tracker()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .begin(kind, now_ms())
}

fn confirm_attempt(sequence: u64) {
    tracker()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .confirm(sequence, now_ms());
}

fn fail_attempt(sequence: u64, reason: &str) {
    tracker()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .fail(sequence, reason, now_ms());
}

pub(super) fn record_worker_failure(kind: NotificationKind, reason: &str) {
    let sequence = begin_attempt(kind);
    fail_attempt(sequence, &format!("系统通知服务未能启动：{reason}"));
}

fn deliver(
    carrier: &mut Option<platform::Carrier>,
    on_click: &Arc<dyn Fn() + Send + Sync>,
    kind: NotificationKind,
    message: &Message,
) -> Result<(), String> {
    let sequence = begin_attempt(kind);
    let result = (|| {
        if carrier.is_none() {
            *carrier = Some(platform::Carrier::new(Arc::clone(on_click))?);
        }
        carrier.as_mut().unwrap().show(message, sequence)
    })();
    if let Err(error) = &result {
        fail_attempt(sequence, &format!("Windows 通知发送失败：{error}"));
    }
    result
}

fn message_for(reminders: &[DueReminder]) -> Option<Message> {
    let first = reminders.first()?;
    let mut chars = first
        .title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c });
    let mut title: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        title.push('…');
    }
    let body = if reminders.len() == 1 {
        format!(
            "「{}」还有 {} 天到期（截止 {}）",
            title.trim(),
            first.days_left,
            first.due_date
        )
    } else {
        format!(
            "「{}」（截止 {}）等 {} 项任务即将到期，请查看应用内提醒。",
            title.trim(),
            first.due_date,
            reminders.len()
        )
    };
    Some(Message {
        title: "任务中心 · 到期提醒".into(),
        body,
    })
}

type Identity = (String, String, String);
fn identities(reminders: &[DueReminder]) -> Vec<Identity> {
    let mut keys: Vec<_> = reminders
        .iter()
        .map(|r| {
            (
                r.task_id.clone(),
                r.mode.as_str().to_owned(),
                r.due_date.clone(),
            )
        })
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

// Re-read immediately before submitting, so a queued request cannot revive a
// completed/archived task or use a replaced deadline, mode, or stale title.
fn select_current(requested: &[DueReminder], current: Vec<DueReminder>) -> Vec<DueReminder> {
    let requested = identities(requested);
    current
        .into_iter()
        .filter(|r| {
            requested
                .binary_search(&(
                    r.task_id.clone(),
                    r.mode.as_str().to_owned(),
                    r.due_date.clone(),
                ))
                .is_ok()
        })
        .collect()
}

struct DeadlineRequest {
    store: TaskStore,
    date: String,
    reminders: Vec<DueReminder>,
    expires: Instant,
    reply: mpsc::SyncSender<()>,
}

enum Request {
    Deadline(DeadlineRequest),
    StudyComplete {
        target_seconds: i64,
        expires: Instant,
    },
    SelfTest {
        expires: Instant,
        reply: mpsc::SyncSender<()>,
    },
}

fn study_completion_message(target_seconds: i64) -> Message {
    let minutes = target_seconds / 60;
    Message {
        title: "任务中心 · 休息提醒".into(),
        body: format!("本轮 {minutes} 分钟专注周期已到，建议起身休息 10–15 分钟。"),
    }
}

/// One worker owns the native windows, message pumps and temporary icons. Requests
/// expire instead of accumulating; no timer retries or delivery writes occur.
pub(super) struct Worker {
    sender: mpsc::SyncSender<Request>,
    stop: Arc<AtomicBool>,
    done: mpsc::Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub(super) fn start(on_click: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Request>(8);
        let (done_sender, done) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let thread = thread::Builder::new().name("system-reminders".into()).spawn(move || {
            let mut carrier: Option<platform::Carrier> = None;
            let mut study_carrier: Option<platform::Carrier> = None;
            let mut last_submitted: Option<(String, Vec<Identity>)> = None;
            while !worker_stop.load(Ordering::SeqCst) {
                if let Some(carrier) = carrier.as_mut() { carrier.pump(); }
                if let Some(carrier) = study_carrier.as_mut() { carrier.pump(); }
                let request = match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(request) => request,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                let request = match request {
                    Request::Deadline(request) => request,
                    Request::StudyComplete { target_seconds, expires } => {
                        if worker_stop.load(Ordering::SeqCst) || Instant::now() >= expires { continue; }
                        let result = deliver(&mut study_carrier, &on_click, NotificationKind::StudyBreak, &study_completion_message(target_seconds));
                        if let Err(error) = result { eprintln!("STUDY_NOTIFICATION=FAILED reason={error}"); }
                        continue;
                    }
                    Request::SelfTest { expires, reply } => {
                        if worker_stop.load(Ordering::SeqCst) || Instant::now() >= expires {
                            let sequence = begin_attempt(NotificationKind::SelfTest);
                            fail_attempt(sequence, "自检通知请求已过期，请稍后重试。");
                        } else {
                            let message = Message { title: "任务中心 · 通知自检".into(), body: "这是一条系统通知测试。若你看到了它，系统通知可以正常显示。应用内提醒不受此测试影响。".into() };
                            let _ = deliver(&mut study_carrier, &on_click, NotificationKind::SelfTest, &message);
                        }
                        let _ = reply.try_send(());
                        continue;
                    }
                };
                let result = (|| -> Result<(), String> {
                    if worker_stop.load(Ordering::SeqCst) || Instant::now() >= request.expires { return Err("request expired".into()); }
                    if local_today().map_err(|e| e.message)? != request.date { return Err("local date changed".into()); }
                    let current = request.store.due_reminders(&request.date).map_err(|e| e.message)?;
                    let reminders = select_current(&request.reminders, current);
                    if reminders.is_empty() { eprintln!("SYSTEM_REMINDER_REQUEST=STALE"); return Ok(()); }
                    let identity = (request.date.clone(), identities(&reminders));
                    if last_submitted.as_ref() == Some(&identity) {
                        eprintln!("SYSTEM_REMINDER_REQUEST=DUPLICATE"); return Ok(());
                    }
                    if worker_stop.load(Ordering::SeqCst) || Instant::now() >= request.expires { return Err("request expired after validation".into()); }
                    deliver(&mut carrier, &on_click, NotificationKind::Deadline, &message_for(&reminders).unwrap())?;
                    last_submitted = Some(identity);
                    Ok(())
                })();
                if let Err(error) = result { eprintln!("SYSTEM_REMINDER_REQUEST=FAILED reason={error}"); }
                let _ = request.reply.try_send(());
            }
            drop(study_carrier);
            drop(carrier); // its window must be destroyed on this owning thread
            let _ = done_sender.send(());
        })?;
        Ok(Self {
            sender,
            stop,
            done,
            thread: Some(thread),
        })
    }

    pub(super) fn submit(&self, store: TaskStore, date: &str, reminders: &[DueReminder]) {
        let (reply, response) = mpsc::sync_channel(1);
        let request = Request::Deadline(DeadlineRequest {
            store,
            date: date.into(),
            reminders: reminders.to_vec(),
            expires: Instant::now() + Duration::from_millis(400),
            reply,
        });
        match self.sender.try_send(request) {
            Ok(()) => {
                // Submit before opening the in-app banner, with a bounded wait.
                if response.recv_timeout(Duration::from_millis(500)).is_err() {
                    eprintln!("SYSTEM_REMINDER_RESULT=UNKNOWN");
                }
            }
            Err(error) => {
                let sequence = begin_attempt(NotificationKind::Deadline);
                fail_attempt(sequence, &format!("系统通知队列不可用：{error}"));
                eprintln!("SYSTEM_REMINDER_QUEUE=FAILED reason={error}");
            }
        }
    }

    pub(super) fn submit_study_completion(&self, target_seconds: i64) {
        let request = Request::StudyComplete {
            target_seconds,
            expires: Instant::now() + Duration::from_secs(2),
        };
        if let Err(error) = self.sender.try_send(request) {
            let sequence = begin_attempt(NotificationKind::StudyBreak);
            fail_attempt(sequence, &format!("休息通知队列不可用：{error}"));
            eprintln!("STUDY_NOTIFICATION_QUEUE=FAILED reason={error}");
        }
    }

    pub(super) fn submit_self_test(&self) -> NotificationStatus {
        let (reply, response) = mpsc::sync_channel(1);
        let request = Request::SelfTest {
            expires: Instant::now() + Duration::from_secs(2),
            reply,
        };
        match self.sender.try_send(request) {
            Ok(()) => {
                let _ = response.recv_timeout(Duration::from_millis(500));
            }
            Err(error) => {
                let sequence = begin_attempt(NotificationKind::SelfTest);
                fail_attempt(sequence, &format!("自检通知队列不可用：{error}"));
            }
        }
        notification_status()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if self.done.recv_timeout(Duration::from_millis(600)).is_ok() {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            eprintln!("SYSTEM_REMINDER_WORKER_STOP=OK");
        } else {
            eprintln!("SYSTEM_REMINDER_WORKER_STOP=DEFERRED");
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{confirm_attempt, Message};
    use std::{
        sync::{
            atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
            Arc, OnceLock,
        },
        time::{Duration, Instant},
    };
    use windows::{
        core::w,
        Win32::{
            Foundation::{
                GetLastError, ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::{
                Shell::{
                    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO,
                    NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION,
                    NIN_BALLOONSHOW, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
                },
                WindowsAndMessaging::{
                    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
                    GetWindowLongPtrW, LoadIconW, PeekMessageW, RegisterClassW, SetWindowLongPtrW,
                    TranslateMessage, GWLP_USERDATA, IDI_INFORMATION, MSG, PM_REMOVE,
                    WINDOW_EX_STYLE, WM_APP, WNDCLASSW, WS_OVERLAPPED,
                },
            },
        },
    };

    const CALLBACK: u32 = WM_APP + 0x41;
    struct Context {
        clicked: AtomicBool,
        attempt: AtomicU64,
        icon_id: AtomicU32,
    }
    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == CALLBACK {
            let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Context;
            // Version 4 returns the icon identifier in lParam's high word. A
            // late event from the preceding balloon must not confirm a new one.
            let icon_id = (lparam.0 as u32 >> 16) & 0xffff;
            let current_icon = context
                .as_ref()
                .map(|context| context.icon_id.load(Ordering::SeqCst));
            if current_icon != Some(icon_id) {
                return DefWindowProcW(hwnd, message, wparam, lparam);
            }
            if lparam.0 as u32 & 0xffff == NIN_BALLOONSHOW {
                if let Some(context) = context.as_ref() {
                    confirm_attempt(context.attempt.load(Ordering::SeqCst));
                }
                eprintln!("SYSTEM_REMINDER_SHELL_EVENT=SHOWN");
            }
            if lparam.0 as u32 & 0xffff == NIN_BALLOONUSERCLICK {
                if let Some(context) = context.as_ref() {
                    context.clicked.store(true, Ordering::SeqCst);
                }
            }
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }

    fn wide<const N: usize>(text: &str) -> [u16; N] {
        let mut result = [0; N];
        let mut index = 0;
        for character in text.chars().map(|c| if c.is_control() { ' ' } else { c }) {
            let mut encoded = [0; 2];
            let units = character.encode_utf16(&mut encoded);
            if index + units.len() >= N {
                break;
            }
            result[index..index + units.len()].copy_from_slice(units);
            index += units.len();
        }
        result
    }

    pub(super) struct Carrier {
        hwnd: HWND,
        context: Box<Context>,
        active: bool,
        expires: Option<Instant>,
        on_click: Arc<dyn Fn() + Send + Sync>,
    }

    impl Carrier {
        pub(super) fn new(on_click: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
            unsafe {
                let instance = HINSTANCE(GetModuleHandleW(None).map_err(|e| e.to_string())?.0);
                static REGISTERED: OnceLock<Result<(), String>> = OnceLock::new();
                REGISTERED
                    .get_or_init(|| {
                        let class = WNDCLASSW {
                            lpfnWndProc: Some(window_proc),
                            hInstance: instance,
                            lpszClassName: w!("TaskCenter.ReminderWindow.v2"),
                            ..Default::default()
                        };
                        if RegisterClassW(&class) == 0
                            && GetLastError() != ERROR_CLASS_ALREADY_EXISTS
                        {
                            return Err("register reminder window class failed".into());
                        }
                        Ok(())
                    })
                    .clone()?;
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("TaskCenter.ReminderWindow.v2"),
                    w!(""),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance),
                    None,
                )
                .map_err(|e| e.to_string())?;
                let mut context = Box::new(Context {
                    clicked: AtomicBool::new(false),
                    attempt: AtomicU64::new(0),
                    icon_id: AtomicU32::new(0),
                });
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    context.as_mut() as *mut Context as isize,
                );
                Ok(Self {
                    hwnd,
                    context,
                    active: false,
                    expires: None,
                    on_click,
                })
            }
        }

        fn remove_icon(&mut self) {
            if self.active {
                let data = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: self.context.icon_id.load(Ordering::SeqCst),
                    ..Default::default()
                };
                if !unsafe { Shell_NotifyIconW(NIM_DELETE, &data) }.as_bool() {
                    eprintln!("SYSTEM_REMINDER_ICON_REMOVE=FAILED");
                }
                self.active = false;
            }
            self.expires = None;
        }

        pub(super) fn show(&mut self, message: &Message, attempt: u64) -> Result<(), String> {
            self.remove_icon();
            self.context.attempt.store(attempt, Ordering::SeqCst);
            self.context
                .icon_id
                .store((attempt % u16::MAX as u64 + 1) as u32, Ordering::SeqCst);
            unsafe {
                let mut data = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: self.hwnd,
                    uID: self.context.icon_id.load(Ordering::SeqCst),
                    uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                    uCallbackMessage: CALLBACK,
                    hIcon: LoadIconW(None, IDI_INFORMATION).map_err(|e| e.to_string())?,
                    szTip: wide("任务中心提醒"),
                    ..Default::default()
                };
                if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                    return Err("Windows 拒绝创建通知图标".into());
                }
                self.active = true;
                data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                if !Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool() {
                    self.remove_icon();
                    return Err("Windows 拒绝通知协议版本".into());
                }
                data.uFlags = NIF_INFO;
                data.szInfoTitle = wide(&message.title);
                data.szInfo = wide(&message.body);
                data.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
                if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                    self.remove_icon();
                    return Err("Windows 明确拒绝提交通知".into());
                }
                self.expires = Some(Instant::now() + Duration::from_secs(20));
                eprintln!("SYSTEM_REMINDER_REQUEST=SUBMITTED");
                Ok(())
            }
        }

        pub(super) fn pump(&mut self) {
            unsafe {
                let mut message = MSG::default();
                for _ in 0..64 {
                    if !PeekMessageW(&mut message, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                        break;
                    }
                    let _ = TranslateMessage(&message);
                    let _ = DispatchMessageW(&message);
                }
            }
            if self.context.clicked.swap(false, Ordering::SeqCst) {
                (self.on_click)();
            }
            if self
                .expires
                .is_some_and(|expires| Instant::now() >= expires)
            {
                self.remove_icon();
            }
        }
    }

    impl Drop for Carrier {
        fn drop(&mut self) {
            self.remove_icon();
            unsafe {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                if let Err(error) = DestroyWindow(self.hwnd) {
                    eprintln!("SYSTEM_REMINDER_WINDOW_REMOVE=FAILED message={error}");
                }
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn utf16_buffer_has_terminator_and_preserves_surrogate_pairs() {
        let text = wide::<6>("😀😀😀");
        assert_eq!(String::from_utf16(&text[..4]).unwrap(), "😀😀");
        assert_eq!(text[4..], [0, 0]);
        assert_eq!(wide::<4>("a\0\nb"), [97, 32, 32, 0]);
    }
}

#[cfg(not(windows))]
mod platform {
    use super::Message;
    use std::sync::Arc;
    pub(super) struct Carrier;
    impl Carrier {
        pub(super) fn new(_: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
            Err("Windows notifications unavailable".into())
        }
        pub(super) fn show(&mut self, _: &Message, _: u64) -> Result<(), String> {
            Err("当前系统不支持 Windows 通知".into())
        }
        pub(super) fn pump(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::ReminderMode;
    fn due(id: &str, title: &str) -> DueReminder {
        DueReminder {
            task_id: id.into(),
            title: title.into(),
            mode: ReminderMode::A,
            days_left: 1,
            due_date: "2026-11-03".into(),
        }
    }
    #[test]
    fn queued_request_uses_current_title_and_excludes_changed_eligibility() {
        let requested = vec![due("one", "old"), due("two", "removed")];
        let current = vec![due("one", "new"), due("three", "not requested")];
        assert_eq!(select_current(&requested, current), vec![due("one", "new")]);
        let mut changed = due("one", "changed date");
        changed.due_date = "2026-11-04".into();
        assert!(select_current(&requested, vec![changed]).is_empty());
    }
    #[test]
    fn notification_summarizes_without_control_characters_or_unbounded_titles() {
        assert!(message_for(&[]).is_none());
        assert!(message_for(&[due("one", "任务\0一")])
            .unwrap()
            .body
            .contains("任务 一"));
        let summary = message_for(&[due("one", &"😀".repeat(300)), due("two", "第二项")]).unwrap();
        assert!(summary.body.contains("2 项任务") && summary.body.contains("2026-11-03"));
        assert!(summary.body.encode_utf16().count() < 256);
    }

    #[test]
    fn notification_status_starts_empty_and_submission_is_unconfirmed() {
        let mut tracker = NotificationTracker::default();
        assert_eq!(tracker.latest, NotificationStatus::default());
        let attempt = tracker.begin(NotificationKind::Deadline, 1000);
        assert_ne!(attempt, 0);
        assert_eq!(tracker.latest.state, Some(NotificationState::Unconfirmed));
        assert_eq!(tracker.latest.kind, Some(NotificationKind::Deadline));
        assert_eq!(tracker.latest.attempted_at_ms, Some(1000));
        assert_eq!(tracker.latest.updated_at_ms, Some(1000));
        assert!(tracker.latest.reason.as_ref().unwrap().contains("尚未"));
    }

    #[test]
    fn notification_status_confirms_only_the_current_pending_attempt() {
        let mut tracker = NotificationTracker::default();
        let old = tracker.begin(NotificationKind::Deadline, 1000);
        let current = tracker.begin(NotificationKind::StudyBreak, 2000);
        tracker.confirm(old, 2500);
        assert_eq!(tracker.latest.state, Some(NotificationState::Unconfirmed));
        tracker.confirm(current, 3000);
        assert_eq!(tracker.latest.state, Some(NotificationState::Confirmed));
        assert_eq!(tracker.latest.updated_at_ms, Some(3000));
        assert_eq!(tracker.latest.attempted_at_ms, Some(2000));
        tracker.fail(current, "迟到的错误", 4000);
        assert_eq!(tracker.latest.state, Some(NotificationState::Confirmed));
    }

    #[test]
    fn notification_status_records_explicit_failure_and_preserves_it_on_late_show() {
        let mut tracker = NotificationTracker::default();
        let attempt = tracker.begin(NotificationKind::SelfTest, 5000);
        tracker.fail(attempt, "Windows 拒绝\n测试", 6000);
        assert_eq!(
            tracker.latest.state,
            Some(NotificationState::ExplicitFailure)
        );
        assert_eq!(tracker.latest.updated_at_ms, Some(6000));
        assert_eq!(tracker.latest.reason.as_deref(), Some("Windows 拒绝 测试"));
        tracker.confirm(attempt, 7000);
        assert_eq!(
            tracker.latest.state,
            Some(NotificationState::ExplicitFailure)
        );
        let next = tracker.begin(NotificationKind::Deadline, 8000);
        tracker.fail(attempt, "旧错误", 9000);
        assert_eq!(tracker.latest.state, Some(NotificationState::Unconfirmed));
        tracker.confirm(next, 10000);
        assert_eq!(tracker.latest.state, Some(NotificationState::Confirmed));
    }

    #[test]
    fn notification_status_serializes_the_documented_read_only_fields() {
        let mut tracker = NotificationTracker::default();
        let attempt = tracker.begin(NotificationKind::SelfTest, 1234);
        tracker.fail(attempt, "明确失败", 2345);
        let json = serde_json::to_value(&tracker.latest).unwrap();
        assert_eq!(json["state"], "explicit_failure");
        assert_eq!(json["kind"], "self_test");
        assert_eq!(json["attemptedAtMs"], 1234);
        assert_eq!(json["updatedAtMs"], 2345);
        assert_eq!(json["reason"], "明确失败");
    }
}
