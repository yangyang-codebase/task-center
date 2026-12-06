param(
    [string]$TestDataDir,
    [switch]$WaitForExit
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$task = (Resolve-Path -LiteralPath (Join-Path $root 'tmp/ep09')).Path
$expected = [IO.Path]::GetFullPath((Join-Path $root 'tmp/ep09'))
if ($task -ne $expected) { throw 'Unexpected task directory' }
if (((Get-Item -LiteralPath $task -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'Task directory is a reparse point' }
$exe = Join-Path $task 'cargo-target/release/task-center-desktop.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build the desktop executable first' }
if ($TestDataDir) {
    # Windows PowerShell 5.1 lacks [IO.Path]::IsPathFullyQualified (added in .NET Core), so accept only
    # drive-absolute (C:\ or C:/) or UNC (\\server\share) forms before resolving.
    if ($TestDataDir -notmatch '^[A-Za-z]:[\\/]' -and $TestDataDir -notmatch '^\\\\[^\\/]+[\\/][^\\/]+') { throw 'TestDataDir must be an absolute path' }
    $testData = (Resolve-Path -LiteralPath $TestDataDir).Path
    $testData = [IO.Path]::GetFullPath($testData).TrimEnd([char]'\')
    $tmpRoot = [IO.Path]::GetFullPath((Join-Path $root 'tmp')).TrimEnd([char]'\')
    if (-not (Test-Path -LiteralPath $testData -PathType Container)) { throw 'TestDataDir must be an existing directory' }
    $localAppData = [Environment]::GetFolderPath('LocalApplicationData')
    if ($localAppData) {
        $localAppData = [IO.Path]::GetFullPath($localAppData).TrimEnd([char]'\')
        if ($testData -eq $localAppData -or $testData.StartsWith($localAppData + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'TestDataDir must not be the local application data directory' }
    }
    if (-not $testData.StartsWith($tmpRoot + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'TestDataDir must be an existing directory under the repository tmp directory' }
    if (((Get-Item -LiteralPath $testData -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'TestDataDir is a reparse point' }
    $env:EP09_TEST_DATA_DIR = $testData
} else {
    $env:EP09_TEST_DATA_DIR = $null
}
$parent = Join-Path $task 'runtime'
if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Path $parent | Out-Null }
if (((Get-Item -LiteralPath $parent -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'Runtime parent is a reparse point' }
$run = Join-Path $parent ([Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $run | Out-Null
$temp = Join-Path $run 'temp'
New-Item -ItemType Directory -Path $temp | Out-Null
$env:EP09_RUNTIME_DIR = $run
$env:TEMP = $temp
$env:TMP = $temp
$process = Start-Process -FilePath $exe -WorkingDirectory $root -PassThru -RedirectStandardOutput (Join-Path $run 'stdout.log') -RedirectStandardError (Join-Path $run 'stderr.log')
"PID=$($process.Id)"
"RUNTIME_DIR=$run"
"DATA_MODE=$(if ($TestDataDir) { 'isolated-test' } else { 'local-app-data' })"
if ($TestDataDir) { "TEST_DATA_DIR=$testData" }
"EXE_SHA256=$((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash)"
"START_UTC=$([DateTimeOffset]::UtcNow.ToString('o'))"
if ($WaitForExit) {
    $process.WaitForExit()
    "HOST_EXIT=$($process.ExitCode)"
    "EXIT_UTC=$([DateTimeOffset]::UtcNow.ToString('o'))"
    if ($process.ExitCode -ne 0) { exit $process.ExitCode }
}
