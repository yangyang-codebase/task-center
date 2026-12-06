param(
    [string]$NodeBin
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$task = Join-Path $root 'tmp/ep09'
$toolchainResolver = Join-Path $PSScriptRoot 'toolchain.ps1'
. $toolchainResolver
$toolchain = Resolve-CargoToolchain -Root $root
Write-Host ("RUST_TOOLCHAIN cargo={0} rustc={1} path={2}" -f $toolchain.CargoVersion, $toolchain.RustcVersion, $toolchain.Bin)
# Windows PowerShell 5.1 reads this file as ANSI, so a default parameter may not contain a
# non-ASCII user name. Resolve node.exe at run time instead: explicit -NodeBin, then the
# per-user runtime path built from USERPROFILE, then PATH, then the machine-wide install.
if ($NodeBin) {
    $node = Join-Path $NodeBin 'node.exe'
    if (-not (Test-Path -LiteralPath $node -PathType Leaf)) { throw "NodeBin does not contain node.exe: $NodeBin" }
} else {
    $candidates = @()
    if ($env:USERPROFILE) { $candidates += (Join-Path $env:USERPROFILE '.cache/codex-runtimes/codex-primary-runtime/dependencies/node/bin/node.exe') }
    $onPath = Get-Command 'node.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) { $candidates += $onPath.Source }
    if ($env:ProgramFiles) { $candidates += (Join-Path $env:ProgramFiles 'nodejs/node.exe') }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { $node = $candidate; break }
    }
    if (-not $node) { throw 'node.exe not found. Add Node.js to PATH or pass -NodeBin <directory containing node.exe>.' }
    $NodeBin = Split-Path -Parent $node
}
$env:PATH = $NodeBin + ';' + $toolchain.Bin + ';' + $env:PATH
$env:CARGO_HOME = Join-Path $task 'cargo'
$env:RUSTUP_HOME = $toolchain.RustupHome
$env:RUSTUP_AUTO_INSTALL = '0'
$env:RUSTUP_TOOLCHAIN = $toolchain.RustupToolchain
$env:CARGO_TARGET_DIR = Join-Path $task 'cargo-target'
$env:TEMP = Join-Path $task 'temp'
$env:TMP = $env:TEMP
foreach ($dir in @($task, $env:TEMP)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }

$app = Join-Path $root 'apps/desktop'
$tsc = Join-Path $app 'node_modules/typescript/bin/tsc'
$vite = Join-Path $app 'node_modules/vite/bin/vite.js'
& $node $tsc --project (Join-Path $app 'tsconfig.json') --noEmit
if ($LASTEXITCODE -ne 0) { throw "TypeScript check failed: $LASTEXITCODE" }
Push-Location -LiteralPath $app
try {
    & $node $vite build --configLoader runner
    if ($LASTEXITCODE -ne 0) { throw "Frontend build failed: $LASTEXITCODE" }
} finally { Pop-Location }

$dev = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/2022/BuildTools/Common7/Tools/VsDevCmd.bat'
$cargo = $toolchain.Cargo
$manifest = Join-Path $root 'apps/desktop/src-tauri/Cargo.toml'
$command = 'call "' + $dev + '" -no_logo -arch=x64 -host_arch=x64 && "' + $cargo + '" build --manifest-path "' + $manifest + '" --release --features tauri/custom-protocol,codex-mcp --locked --offline'
& $env:ComSpec /d /s /c $command
if ($LASTEXITCODE -ne 0) { throw "Desktop build failed: $LASTEXITCODE" }
"DESKTOP_EXE=$(Join-Path $env:CARGO_TARGET_DIR 'release/task-center-desktop.exe')"
"CODEX_BRIDGE_EXE=$(Join-Path $env:CARGO_TARGET_DIR 'release/task-center-codex.exe')"
