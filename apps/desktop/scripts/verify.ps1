param(
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [string]$NodeBin
)
$ErrorActionPreference = 'Stop'

# One-command local verification: Rust tests, TypeScript check, Vite build and the full
# desktop build. Every stage uses the project-isolated toolchain and caches under tmp/ep09,
# mirroring build.ps1, so no global PATH entry is required. The file is kept ASCII so that
# Windows PowerShell 5.1 can read it regardless of the user's ANSI code page.

$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$app = Join-Path $root 'apps/desktop'
$task = Join-Path $root 'tmp/ep09'
$testData = Join-Path $task 'verify-tests'

$results = @()

function Write-StageResult {
    param([string]$Name, [double]$Seconds, [string]$Status)
    Write-Host ('[{0}] {1} ({2:N1}s)' -f $Status, $Name, $Seconds)
}

function Show-Summary {
    Write-Host ''
    Write-Host 'Stage summary:'
    foreach ($result in $script:results) {
        Write-Host ('  {0,-32} {1,8:N1}s  {2}' -f $result.Name, $result.Seconds, $result.Status)
    }
}

function Invoke-Stage {
    param(
        [string]$Name,
        [scriptblock]$Body
    )
    Write-Host ''
    Write-Host ('==> ' + $Name)
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        & $Body
    } catch {
        $watch.Stop()
        $seconds = $watch.Elapsed.TotalSeconds
        $script:results += [pscustomobject]@{ Name = $Name; Seconds = $seconds; Status = 'FAILED' }
        Write-StageResult -Name $Name -Seconds $seconds -Status 'FAILED'
        Write-Host ('VERIFY_FAILED stage=' + $Name)
        Write-Host ('ERROR: ' + $_.Exception.Message)
        Show-Summary
        exit 1
    }
    $watch.Stop()
    $seconds = $watch.Elapsed.TotalSeconds
    $script:results += [pscustomobject]@{ Name = $Name; Seconds = $seconds; Status = 'OK' }
    Write-StageResult -Name $Name -Seconds $seconds -Status 'OK'
}

function Assert-NativeExit {
    param([string]$What)
    if ($LASTEXITCODE -ne 0) {
        throw ($What + ' exited with code ' + $LASTEXITCODE)
    }
}

foreach ($dir in @($task, (Join-Path $task 'temp'), $testData)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}

$toolchainResolver = Join-Path $PSScriptRoot 'toolchain.ps1'
. $toolchainResolver
$toolchain = Resolve-CargoToolchain -Root $root
$cargo = $toolchain.Cargo
$rustBin = $toolchain.Bin
Write-Host ("RUST_TOOLCHAIN cargo={0} rustc={1}" -f $toolchain.CargoVersion, $toolchain.RustcVersion)
$manifest = Join-Path $app 'src-tauri/Cargo.toml'
$dev = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/2022/BuildTools/Common7/Tools/VsDevCmd.bat'
if (-not (Test-Path -LiteralPath $dev -PathType Leaf)) {
    throw ('MSVC Build Tools environment script not found: ' + $dev)
}

# Same Node lookup order as build.ps1: explicit -NodeBin, the per-user runtime used by this
# project, PATH, then the machine-wide install. Nothing is installed or downloaded.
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
}
$NodeBin = Split-Path -Parent $node

$tsc = Join-Path $app 'node_modules/typescript/bin/tsc'
$vite = Join-Path $app 'node_modules/vite/bin/vite.js'
if (-not (Test-Path -LiteralPath $tsc -PathType Leaf) -or -not (Test-Path -LiteralPath $vite -PathType Leaf)) {
    throw 'apps/desktop/node_modules is missing TypeScript or Vite; prepare dependencies as described in apps/desktop/README.md'
}

$env:PATH = $NodeBin + ';' + $rustBin + ';' + $env:PATH
$env:CARGO_HOME = Join-Path $task 'cargo'
$env:RUSTUP_HOME = $toolchain.RustupHome
$env:RUSTUP_AUTO_INSTALL = '0'
$env:RUSTUP_TOOLCHAIN = $toolchain.RustupToolchain
$env:CARGO_TARGET_DIR = Join-Path $task 'cargo-target'
$env:TEMP = Join-Path $task 'temp'
$env:TMP = $env:TEMP
# Rust tests refuse to run without an isolated, existing parent directory for their data.
$env:EP09_TEST_DIR = $testData
$env:EP08_TEST_DIR = $testData

$total = [System.Diagnostics.Stopwatch]::StartNew()

Invoke-Stage '1/5 layout tests' {
    & $node --test (Join-Path $app 'scripts/schedule/layout.test.mjs')
    Assert-NativeExit 'layout tests'
}

if ($SkipTests) {
    Write-Host 'SKIP 2/5 cargo test (-SkipTests)'
} else {
    Invoke-Stage '2/5 cargo test' {
        $command = 'call "' + $dev + '" -no_logo -arch=x64 -host_arch=x64 && "' + $cargo + '" test --manifest-path "' + $manifest + '" --lib --features tauri/custom-protocol --locked --offline -- --nocapture'
        & $env:ComSpec /d /s /c $command
        Assert-NativeExit 'cargo test'
    }
}

Invoke-Stage '3/5 tsc --noEmit' {
    & $node $tsc --project (Join-Path $app 'tsconfig.json') --noEmit
    Assert-NativeExit 'tsc --noEmit'
}

Invoke-Stage '4/5 vite build' {
    Push-Location -LiteralPath $app
    try {
        & $node $vite build --configLoader runner
        Assert-NativeExit 'vite build'
    } finally {
        Pop-Location
    }
}

if ($SkipBuild) {
    Write-Host ''
    Write-Host 'SKIP 5/5 build.ps1 (-SkipBuild)'
} else {
    Invoke-Stage '5/5 build.ps1' {
        & (Join-Path $PSScriptRoot 'build.ps1')
    }
}

$total.Stop()
$seconds = $total.Elapsed.TotalSeconds
Write-Host ''
Write-Host ('VERIFY_OK total={0:N1}s' -f $seconds)
Show-Summary
exit 0
