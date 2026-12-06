//! Authenticated loopback transport between the running application and the
//! local Codex MCP bridge. The bridge never opens the task database.
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;

use crate::tasks::{is_reparse_point, TaskStore};

type HmacSha256 = Hmac<Sha256>;
const FIRST_PORT: u16 = 47664;
const LAST_PORT: u16 = 47673;
const MAX_LINE: u64 = 4 * 1024 * 1024;
const MAX_REQUEST: usize = 16 * 1024;
const CREDENTIAL_FILE: &str = "codex-credential.bin";

#[cfg(windows)]
mod windows_secret {
    use std::{ffi::c_void, io, ptr, slice};

    #[repr(C)]
    struct Blob { size: u32, data: *mut u8 }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(input: *const Blob, description: *const u16, entropy: *const Blob,
            reserved: *mut c_void, prompt: *const c_void, flags: u32, output: *mut Blob) -> i32;
        fn CryptUnprotectData(input: *const Blob, description: *mut *mut u16, entropy: *const Blob,
            reserved: *mut c_void, prompt: *const c_void, flags: u32, output: *mut Blob) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" { fn LocalFree(memory: *mut c_void) -> *mut c_void; }
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(algorithm: *mut c_void, buffer: *mut u8, size: u32, flags: u32) -> i32;
    }

    pub fn random() -> Result<[u8; 32], String> {
        let mut bytes = [0_u8; 32];
        // BCRYPT_USE_SYSTEM_PREFERRED_RNG: no user-controlled entropy source.
        let status = unsafe { BCryptGenRandom(ptr::null_mut(), bytes.as_mut_ptr(), 32, 2) };
        if status < 0 { return Err(format!("无法生成安全随机数（状态 {status}）")); }
        Ok(bytes)
    }

    fn crypt(input: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = Blob { size: input.len().try_into().map_err(|_| "凭据过大")?, data: input.as_ptr() as *mut u8 };
        let mut output = Blob { size: 0, data: ptr::null_mut() };
        // CRYPTPROTECT_UI_FORBIDDEN: never display an unexpected system prompt.
        let ok = unsafe {
            if protect {
                CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null_mut(), ptr::null(), 1, &mut output)
            } else {
                CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null_mut(), ptr::null(), 1, &mut output)
            }
        };
        if ok == 0 {
            return Err(format!("无法处理当前 Windows 用户的 Codex 凭据：{}", io::Error::last_os_error()));
        }
        if output.data.is_null() || output.size > 65536 {
            if !output.data.is_null() { unsafe { LocalFree(output.data.cast()); } }
            return Err("Codex 凭据返回了无效数据。".into());
        }
        let bytes = unsafe { slice::from_raw_parts(output.data, output.size as usize).to_vec() };
        unsafe { LocalFree(output.data.cast()); }
        Ok(bytes)
    }

    pub fn protect(input: &[u8]) -> Result<Vec<u8>, String> { crypt(input, true) }
    pub fn unprotect(input: &[u8]) -> Result<Vec<u8>, String> { crypt(input, false) }
}

#[cfg(not(windows))]
mod windows_secret {
    pub fn random() -> Result<[u8; 32], String> { Err("Codex 连接目前只支持 Windows。".into()) }
    pub fn protect(_: &[u8]) -> Result<Vec<u8>, String> { Err("Codex 连接目前只支持 Windows。".into()) }
    pub fn unprotect(_: &[u8]) -> Result<Vec<u8>, String> { Err("Codex 连接目前只支持 Windows。".into()) }
}

fn read_secret(directory: &Path) -> Result<Option<[u8; 32]>, String> {
    let path = directory.join(CREDENTIAL_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("无法检查 Codex 凭据：{error}")),
    };
    if is_reparse_point(&metadata) || !metadata.is_file() || metadata.len() > 65536 {
        return Err("Codex 凭据不是可读取的普通文件。".into());
    }
    let encrypted = fs::read(path).map_err(|error| format!("无法读取 Codex 凭据：{error}"))?;
    let secret = windows_secret::unprotect(&encrypted)?;
    let secret: [u8; 32] = secret.try_into().map_err(|_| "Codex 凭据长度无效。")?;
    Ok(Some(secret))
}

pub fn is_configured(directory: &Path) -> Result<bool, String> {
    read_secret(directory).map(|secret| secret.is_some())
}

/// The user has explicitly reset the connection and all grants are already
/// revoked. Remove only the app-owned credential file, never a directory or a
/// Windows reparse point.
pub fn reset_credential(directory: &Path) -> Result<(), String> {
    let path = directory.join(CREDENTIAL_FILE);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("授权已撤销，但无法检查连接凭据：{error}")),
    };
    if is_reparse_point(&metadata) || !metadata.is_file() {
        return Err("授权已撤销，但连接凭据不是普通文件，未删除。".into());
    }
    fs::remove_file(path).map_err(|error| format!("授权已撤销，但无法清除连接凭据：{error}"))
}

/// Called only after the user chooses to authorize a task.
pub fn ensure_secret(directory: &Path) -> Result<[u8; 32], String> {
    if let Some(secret) = read_secret(directory)? { return Ok(secret); }
    let secret = windows_secret::random()?;
    let encrypted = windows_secret::protect(&secret)?;
    let path = directory.join(CREDENTIAL_FILE);
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path)
        .map_err(|error| format!("无法创建 Codex 凭据：{error}"))?;
    if let Err(error) = file.write_all(&encrypted).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(format!("无法保存 Codex 凭据：{error}"));
    }
    Ok(secret)
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes { result.push(DIGITS[(byte >> 4) as usize] as char); result.push(DIGITS[(byte & 15) as usize] as char); }
    result
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || !text.is_ascii() { return None; }
    text.as_bytes().chunks_exact(2).map(|pair| {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        Some(((high << 4) | low) as u8)
    }).collect()
}

fn mac(key: &[u8; 32], domain: &[u8], nonce: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(domain);
    mac.update(nonce);
    mac.update(payload);
    mac.finalize().into_bytes().to_vec()
}

fn valid_mac(key: &[u8; 32], domain: &[u8], nonce: &[u8], payload: &[u8], proof: &[u8]) -> bool {
    let mut verifier = HmacSha256::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    verifier.update(domain);
    verifier.update(nonce);
    verifier.update(payload);
    verifier.verify_slice(proof).is_ok()
}

fn read_line(reader: &mut BufReader<TcpStream>) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    let timeout = reader.get_ref().read_timeout()?.ok_or_else(|| io::Error::other("missing frame timeout"))?;
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() { return Err(io::ErrorKind::TimedOut.into()); }
        reader.get_ref().set_read_timeout(Some(remaining))?;
        let available = reader.fill_buf()?;
        let newline = available.iter().position(|&byte| byte == b'\n');
        let count = newline.map_or(available.len(), |index| index + 1);
        if count == 0 || result.len() + count > MAX_LINE as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid message length"));
        }
        result.extend_from_slice(&available[..count]);
        reader.consume(count);
        if newline.is_some() { break; }
    }
    reader.get_ref().set_read_timeout(Some(timeout))?;
    result.pop();
    Ok(result)
}

fn write_json(stream: &mut TcpStream, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *stream, value)?;
    stream.write_all(b"\n")?;
    stream.flush()
}

fn handle_request(store: &TaskStore, request: &Value, changed: &dyn Fn(&str, i64)) -> Value {
    match request.get("op").and_then(Value::as_str) {
        Some("list") => match store.codex_tasks() {
            Ok(tasks) => json!({"ok": true, "tasks": tasks}),
            Err(error) => json!({"ok": false, "code": error.code, "message": error.message}),
        },
        Some("update") => {
            let values = (
                request.get("task_id").and_then(Value::as_str),
                request.get("expected_revision").and_then(Value::as_i64),
                request.get("progress").and_then(Value::as_i64),
                request.get("request_id").and_then(Value::as_str),
            );
            match values {
                (Some(id), Some(revision), Some(progress), Some(request_id)) => {
                    match store.codex_update_progress(id, revision, progress, request_id) {
                        Ok(result) => {
                            if result.changed && !result.duplicate { changed(id, progress); }
                            json!({"ok": true, "result": result})
                        }
                        Err(error) => json!({"ok": false, "code": error.code, "message": error.message}),
                    }
                }
                _ => json!({"ok": false, "code": "VALIDATION", "message": "请求参数无效。"}),
            }
        }
        _ => json!({"ok": false, "code": "VALIDATION", "message": "不支持的操作。"}),
    }
}

fn handle_connection(stream: TcpStream, key: &[u8; 32], store: &TaskStore, changed: &dyn Fn(&str, i64)) -> io::Result<()> {
    // On Windows an accepted socket can inherit the listener's nonblocking
    // mode. Each client uses bounded blocking reads and writes instead.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(stream);
    let hello: Value = serde_json::from_slice(&read_line(&mut reader)?)?;
    let nonce = hello.get("nonce").and_then(Value::as_str).and_then(from_hex)
        .filter(|value| value.len() == 32)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid challenge"))?;
    write_json(reader.get_mut(), &json!({"proof": to_hex(&mac(key, b"task-center-server-v1", &nonce, b""))}))?;
    let envelope: Value = serde_json::from_slice(&read_line(&mut reader)?)?;
    let request = envelope.get("request").ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing request"))?;
    let proof = envelope.get("proof").and_then(Value::as_str).and_then(from_hex)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing proof"))?;
    let payload = serde_json::to_vec(request)?;
    if payload.len() > MAX_REQUEST {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "request too large"));
    }
    if !valid_mac(key, b"task-center-client-v1", &nonce, &payload, &proof) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "authentication failed"));
    }
    let response = handle_request(store, request, changed);
    let payload = serde_json::to_vec(&response)?;
    let proof = to_hex(&mac(key, b"task-center-response-v1", &nonce, &payload));
    write_json(reader.get_mut(), &json!({"response": response, "proof": proof}))
}

pub struct CodexServer {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    #[cfg(test)]
    port: u16,
}

impl Drop for CodexServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

pub fn start_server(
    directory: &Path, store: TaskStore, changed: Arc<dyn Fn(&str, i64) + Send + Sync>,
) -> Result<CodexServer, String> {
    let key = ensure_secret(directory)?;
    let mut listener = None;
    for port in FIRST_PORT..=LAST_PORT {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
            Ok(bound) => { listener = Some(bound); break; }
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => continue,
            Err(error) => return Err(format!("无法启动 Codex 本机连接：{error}")),
        }
    }
    let listener = listener.ok_or("没有可用的 Codex 本机连接端口。")?;
    #[cfg(test)]
    let port = listener.local_addr().map_err(|error| format!("无法读取 Codex 连接端口：{error}"))?.port();
    listener.set_nonblocking(true).map_err(|error| format!("无法设置 Codex 本机连接：{error}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::Builder::new().name("codex-bridge".into()).spawn(move || {
        while !worker_stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    if let Err(error) = handle_connection(stream, &key, &store, changed.as_ref()) {
                        eprintln!("CODEX_CONNECTION_FAILED kind={:?}", error.kind());
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
                Err(_) => thread::sleep(Duration::from_millis(200)),
            }
        }
    }).map_err(|error| format!("无法启动 Codex 连接线程：{error}"))?;
    Ok(CodexServer { stop, worker: Some(worker), #[cfg(test)] port })
}

/// Retention also runs when no task currently has a grant. Waking the receiver
/// lets shutdown join the worker without waiting for the hourly timer.
pub struct RetentionWorker {
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
}

impl RetentionWorker {
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
    }
}

impl Drop for RetentionWorker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

pub fn start_retention(store: TaskStore) -> Result<RetentionWorker, String> {
    // Do not start a Codex connection if the initial cleanup cannot run.
    store.codex_prune().map_err(|error| format!("无法清理 Codex 记录：{}", error.message))?;
    let (stop, receiver) = mpsc::channel();
    let error = Arc::new(Mutex::new(None));
    let worker_error = Arc::clone(&error);
    let worker = thread::Builder::new().name("codex-retention".into()).spawn(move || {
        let mut retry_after = Duration::from_secs(3600);
        loop {
        match receiver.recv_timeout(retry_after) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match store.codex_prune() {
            Ok(()) => {
                *worker_error.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
                retry_after = Duration::from_secs(3600);
            }
            Err(failure) => {
                eprintln!("CODEX_RETENTION_FAILED code={}", failure.code);
                *worker_error.lock().unwrap_or_else(|poison| poison.into_inner()) =
                    Some(format!("无法清理 Codex 记录：{}", failure.message));
                retry_after = Duration::from_secs(60);
            }
        }
        }
    }).map_err(|error| format!("无法启动 Codex 记录清理：{error}"))?;
    Ok(RetentionWorker { stop, worker: Some(worker), error })
}

/// Used by the MCP bridge. Prove the server knows the key before sending a
/// request, so another local process occupying a candidate port gets no secret.
pub fn call(directory: &Path, request: &Value) -> Result<Value, String> {
    let key = read_secret(directory)?.ok_or("请先在任务中心授权一个任务。")?;
    let payload = serde_json::to_vec(request).map_err(|_| "无法编码 Codex 请求。")?;
    if payload.len() > MAX_REQUEST { return Err("Codex 请求过大。".into()); }
    for port in FIRST_PORT..=LAST_PORT {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(150)) else { continue; };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let nonce = windows_secret::random()?;
        if write_json(&mut stream, &json!({"nonce": to_hex(&nonce)})).is_err() { continue; }
        let mut reader = BufReader::new(stream);
        let Ok(line) = read_line(&mut reader) else { continue; };
        let Ok(hello) = serde_json::from_slice::<Value>(&line) else { continue; };
        let proof = hello.get("proof").and_then(Value::as_str).and_then(from_hex).unwrap_or_default();
        if !valid_mac(&key, b"task-center-server-v1", &nonce, b"", &proof) { continue; }
        reader.get_mut().set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|_| "无法设置 Codex 连接超时。")?;
        let proof = to_hex(&mac(&key, b"task-center-client-v1", &nonce, &payload));
        write_json(reader.get_mut(), &json!({"request": request, "proof": proof}))
            .map_err(|error| format!("Codex 请求发送失败，请先核对结果再重试（{:?}）。", error.kind()))?;
        let line = read_line(&mut reader).map_err(|_| "Codex 请求结果不明，请先核对结果再重试。")?;
        let envelope: Value = serde_json::from_slice(&line).map_err(|_| "Codex 响应无效，请先核对结果再重试。")?;
        let response = envelope.get("response").ok_or("Codex 响应无效，请先核对结果再重试。")?;
        let proof = envelope.get("proof").and_then(Value::as_str).and_then(from_hex).unwrap_or_default();
        let response_payload = serde_json::to_vec(response).map_err(|_| "Codex 响应无效，请先核对结果再重试。")?;
        if !valid_mac(&key, b"task-center-response-v1", &nonce, &response_payload, &proof) {
            return Err("Codex 响应认证失败，请先核对结果再重试。".into());
        }
        return Ok(response.clone());
    }
    Err("无法连接任务中心，请确认应用正在运行并已授权任务。".into())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{env, path::PathBuf, sync::atomic::AtomicUsize, time::{SystemTime, UNIX_EPOCH}};

    fn isolated_store() -> (PathBuf, TaskStore) {
        let parent = PathBuf::from(env::var_os("EP09_TEST_DIR").expect("isolated EP09_TEST_DIR is required"));
        assert!(parent.is_absolute() && parent.is_dir());
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let directory = parent.join(format!("codex-transport-{}-{nonce}", std::process::id()));
        fs::create_dir(&directory).unwrap();
        let store = TaskStore::open_at(&directory).unwrap();
        (directory, store)
    }

    #[test]
    fn trickling_frame_expires_even_when_individual_reads_succeed() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        peer.write_all(b" ").unwrap();
        let writer = thread::spawn(move || {
            for _ in 0..20 {
                thread::sleep(Duration::from_millis(100));
                if peer.write_all(b" ").is_err() { break; }
            }
        });
        let mut reader = BufReader::new(stream);
        let error = read_line(&mut reader).unwrap_err();
        drop(reader);
        writer.join().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn confirmed_reset_revokes_grants_and_recreates_the_credential() {
        let (directory, store) = isolated_store();
        let task = store.create("reset-task", "kept", "").unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        let before = ensure_secret(&directory).unwrap();
        store.codex_revoke_all().unwrap();
        reset_credential(&directory).unwrap();
        assert!(store.codex_grants().unwrap().is_empty());
        assert_eq!(store.list().unwrap()[0].title, "kept");
        assert_ne!(ensure_secret(&directory).unwrap(), before);
    }

    #[test]
    fn authenticated_connection_respects_grants_and_shutdown() {
        let (directory, store) = isolated_store();
        let task = store.create("transport-task", "authorized", "private").unwrap();
        store.codex_set_grant(&task.id, true).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let changed = Arc::clone(&calls);
        let server = start_server(&directory, store.clone(), Arc::new(move |_, _| {
            changed.fetch_add(1, Ordering::SeqCst);
        })).unwrap();
        let secret = read_secret(&directory).unwrap().unwrap();
        let protected = fs::read(directory.join(CREDENTIAL_FILE)).unwrap();
        assert!(!protected.windows(secret.len()).any(|window| window == secret));

        let list = call(&directory, &json!({"op": "list"})).unwrap();
        assert_eq!(list["ok"], true);
        assert_eq!(list["tasks"][0]["id"], task.id);
        assert!(list["tasks"][0].get("description").is_none());

        let response = call(&directory, &json!({
            "op": "update", "task_id": task.id, "expected_revision": 1,
            "progress": 40, "request_id": "transport-update",
        })).unwrap();
        assert_eq!(response["ok"], true);
        assert_eq!(response["result"]["progress"], 40);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // A local peer without the key receives no authenticated response and
        // cannot cause a write, even if it knows the task ID.
        let mut attacker = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        attacker.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write_json(&mut attacker, &json!({"nonce": to_hex(&[7_u8; 32])})).unwrap();
        let mut attacker = BufReader::new(attacker);
        let _ = read_line(&mut attacker).unwrap();
        write_json(attacker.get_mut(), &json!({
            "request": {"op": "update", "task_id": task.id, "expected_revision": 2, "progress": 90, "request_id": "attack"},
            "proof": to_hex(&[0_u8; 32]),
        })).unwrap();
        assert!(read_line(&mut attacker).is_err());
        assert_eq!(store.codex_tasks().unwrap()[0].progress, 40);

        store.codex_set_grant(&task.id, false).unwrap();
        let denied = call(&directory, &json!({
            "op": "update", "task_id": task.id, "expected_revision": 2,
            "progress": 50, "request_id": "after-revoke",
        })).unwrap();
        assert_eq!(denied["code"], "FORBIDDEN");
        drop(server);
        assert!(call(&directory, &json!({"op": "list"})).is_err());
    }
}
