//! Local MCP adapter. It forwards authenticated requests to the running app;
//! it never opens the task database.
use std::path::PathBuf;

use rmcp::{handler::server::wrapper::Parameters, schemars, tool, tool_router, transport::stdio, ServiceExt};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ProgressRequest {
    /// ID returned by list_authorized_tasks.
    task_id: String,
    /// Latest revision returned by list_authorized_tasks.
    expected_revision: i64,
    /// New integer progress from 0 to 100.
    progress: i64,
    /// Unique ID for this logical update; reuse the same ID and payload after a timeout.
    request_id: String,
}

#[derive(Clone)]
struct TaskCenterBridge { data_directory: PathBuf }

impl TaskCenterBridge {
    async fn request(&self, request: Value) -> String {
        let directory = self.data_directory.clone();
        match tokio::task::spawn_blocking(move || task_center_desktop::codex_transport::call(&directory, &request)).await {
            Ok(Ok(response)) => response.to_string(),
            Ok(Err(message)) => json!({"ok": false, "code": "CONNECTION", "message": message}).to_string(),
            Err(_) => json!({"ok": false, "code": "CONNECTION", "message": "连接任务中心的工作线程未完成。"}).to_string(),
        }
    }
}

#[tool_router(server_handler)]
impl TaskCenterBridge {
    #[tool(description = "List only tasks explicitly authorized by the user for Codex. Read the latest revision before updating progress.",
        annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_authorized_tasks(&self) -> String {
        self.request(json!({"op": "list"})).await
    }

    #[tool(description = "Update one authorized task's progress. A stale revision is rejected; never overwrite a conflict blindly. Retry an uncertain result only with the same request_id and identical payload.",
        annotations(read_only_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn update_task_progress(&self, Parameters(args): Parameters<ProgressRequest>) -> String {
        self.request(json!({
            "op": "update", "task_id": args.task_id, "expected_revision": args.expected_revision,
            "progress": args.progress, "request_id": args.request_id,
        })).await
    }
}

fn data_directory() -> Result<PathBuf, String> {
    let mut arguments = std::env::args_os().skip(1);
    let explicit = match arguments.next() {
        None => None,
        Some(flag) if flag == "--data-dir" => {
            let value = arguments.next().ok_or("--data-dir 需要一个目录。")?;
            if arguments.next().is_some() { return Err("存在多余参数。".into()); }
            Some(PathBuf::from(value))
        }
        Some(_) => return Err("仅支持 --data-dir 参数。".into()),
    };
    let directory = match explicit {
        Some(directory) => directory,
        None => {
            let executable = std::env::current_exe().map_err(|error| format!("无法定位适配器：{error}"))?;
            let parent = executable.parent().ok_or("无法定位应用目录。")?;
            if parent.join("portable.marker").is_file() {
                parent.join("data")
            } else {
                PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("无法定位用户数据目录。")?)
                    .join("local.taskcenter.desktop")
            }
        }
    };
    if !directory.is_absolute() || !directory.is_dir() {
        return Err("任务中心数据目录不存在或不是绝对路径。".into());
    }
    Ok(directory)
}

#[tokio::main]
async fn main() {
    let result = async {
        let data_directory = data_directory()?;
        let server = TaskCenterBridge { data_directory }.serve(stdio()).await
            .map_err(|error| format!("无法启动 MCP 适配器：{error}"))?;
        server.waiting().await.map_err(|error| format!("MCP 适配器异常结束：{error}"))?;
        Ok::<(), String>(())
    }.await;
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
