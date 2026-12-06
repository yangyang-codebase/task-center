# Task Center

Windows 本地任务管理桌面应用，使用 Tauri 2、React、TypeScript、Rust 和 SQLite。正式工程位于 `apps/desktop`；周历和进度控件已包含在应用源码中。

## 环境

- Windows x64，Microsoft Visual Studio 2022 Build Tools（C++ 桌面开发与 Windows SDK），WebView2 Runtime。
- Node.js 24、pnpm 11.25.0、Rust MSVC 工具链；将 Node 和 Cargo 加入当前终端 PATH。
- 依赖版本以 `pnpm-lock.yaml` 和 `Cargo.lock` 为准。

## 安装依赖

从仓库根目录在 PowerShell 执行：

```powershell
pnpm --dir apps/desktop install --frozen-lockfile
$env:CARGO_HOME = Join-Path $PWD 'tmp/ep09/cargo'
cargo fetch --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --target x86_64-pc-windows-msvc
```

首次准备依赖需要网络；构建和测试脚本随后使用项目内 Cargo 缓存及 `--locked --offline`。不要复制个人数据库或凭证到仓库。

## 测试和构建

```powershell
# 布局单测、Rust 单测、TypeScript、Vite、Windows release 完整构建
& ./apps/desktop/scripts/verify.ps1
# 只构建（含 TypeScript、Vite、桌面程序与本地 MCP 桥接程序）
& ./apps/desktop/scripts/build.ps1
```

Node 不在 PATH 时，给脚本传入 `-NodeBin <包含 node.exe 的目录>`。测试数据库、缓存和构建输出均放在仓库内 `tmp/ep09`，不提交到 Git。

## 启动

先完成构建，再执行：

```powershell
& ./apps/desktop/scripts/start.ps1
```

正常启动会使用当前用户的本地应用数据。需要隔离试运行时，先在仓库 `tmp/ep09` 下创建目录，再将其绝对路径传给 `start.ps1 -TestDataDir <目录> -WaitForExit`；不要使用真实任务数据库做测试。

## 范围与限制

本仓库仅保存当前核心源码、配置、图标、迁移、有效单测及构建脚本，不包含旧开发历史、内部文档、交付包、缓存、运行数据或账号资料。未包含安装器或发布自动化。

新机器全新联网安装、非 Windows 平台、安装包和真实窗口端到端操作未在此次源码导出中验证。源码构建成功不代表用户完成产品验收。本仓库未新增开源许可证，已有源码版权声明保持原样。
