# Shared local-only Rust and Tauri CLI discovery for Windows PowerShell 5.1.
# This file is intentionally ASCII-only for PowerShell's legacy script encoding.

function Resolve-CargoToolchain {
    param([Parameter(Mandatory = $true)][string]$Root)

    $projectRustupHome = Join-Path $Root '.tools/rust/rustup'
    $rustupHome = $env:RUSTUP_HOME
    if (Test-Path -LiteralPath $projectRustupHome -PathType Container) {
        $rustupHome = $projectRustupHome
    }
    $installedToolchains = @()
    if ($rustupHome) {
        $toolchainDir = Join-Path $rustupHome 'toolchains'
        if (Test-Path -LiteralPath $toolchainDir -PathType Container) {
            $installedToolchains = @(Get-ChildItem -LiteralPath $toolchainDir -Directory | ForEach-Object { $_.Name })
        }
    }
    $rustupToolchain = $env:RUSTUP_TOOLCHAIN
    if ($installedToolchains.Count -eq 1) {
        $rustupToolchain = $installedToolchains[0]
    } elseif ($rustupToolchain -and $installedToolchains -notcontains $rustupToolchain) {
        $rustupToolchain = $null
    }
    $probeEnvironments = @([pscustomobject]@{ Home = $rustupHome; Toolchain = $rustupToolchain })
    if ($rustupHome -eq $projectRustupHome) {
        # A present but incomplete project toolchain must not hide a working
        # standard installation. Probe it again with the caller's environment.
        $probeEnvironments += [pscustomobject]@{ Home = $env:RUSTUP_HOME; Toolchain = $env:RUSTUP_TOOLCHAIN }
    }

    $candidates = @()
    $projectBin = Join-Path $Root '.tools/rust/cargo/bin'
    $candidates += (Join-Path $projectBin 'cargo.exe')

    $onPath = Get-Command 'cargo.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) { $candidates += $onPath.Source }

    if ($env:USERPROFILE) {
        $candidates += (Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe')
    }

    $seen = @{}
    foreach ($candidate in $candidates) {
        if (-not $candidate) { continue }
        $full = [IO.Path]::GetFullPath($candidate)
        $key = $full.ToLowerInvariant()
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { continue }

        $bin = Split-Path -Parent $full
        $rustc = Join-Path $bin 'rustc.exe'
        if (-not (Test-Path -LiteralPath $rustc -PathType Leaf)) {
            $onPathRustc = Get-Command 'rustc.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($onPathRustc) { $rustc = $onPathRustc.Source }
        }
        if (-not (Test-Path -LiteralPath $rustc -PathType Leaf)) { continue }

        foreach ($probeEnvironment in $probeEnvironments) {
            $oldPath = $env:PATH
            $oldRustupHome = $env:RUSTUP_HOME
            $oldRustupToolchain = $env:RUSTUP_TOOLCHAIN
            $oldAutoInstall = $env:RUSTUP_AUTO_INSTALL
            try {
                $env:PATH = $bin + ';' + $env:PATH
                $env:RUSTUP_HOME = $probeEnvironment.Home
                $env:RUSTUP_AUTO_INSTALL = '0'
                $env:RUSTUP_TOOLCHAIN = $probeEnvironment.Toolchain
                $cargoVersion = & $full --version 2>&1
                $cargoExit = $LASTEXITCODE
                $rustcVersion = & $rustc --version 2>&1
                $rustcExit = $LASTEXITCODE
            } catch {
                continue
            } finally {
                $env:PATH = $oldPath
                $env:RUSTUP_HOME = $oldRustupHome
                $env:RUSTUP_TOOLCHAIN = $oldRustupToolchain
                $env:RUSTUP_AUTO_INSTALL = $oldAutoInstall
            }

            if ($cargoExit -eq 0 -and $rustcExit -eq 0) {
                return [pscustomobject]@{
                    Cargo = $full
                    Rustc = [IO.Path]::GetFullPath($rustc)
                    Bin = $bin
                    CargoVersion = ([string]($cargoVersion | Select-Object -First 1)).Trim()
                    RustcVersion = ([string]($rustcVersion | Select-Object -First 1)).Trim()
                    RustupHome = $probeEnvironment.Home
                    RustupToolchain = $probeEnvironment.Toolchain
                }
            }
        }
    }

    throw 'No working local Cargo/Rustc toolchain was found. Checked the project toolchain, PATH, and %USERPROFILE%\.cargo\bin. No tools were installed or downloaded.'
}

function Resolve-CargoTauriExecutable {
    param([Parameter(Mandatory = $true)][string]$Root)

    $candidates = @(
        (Join-Path $Root '.tools/rust/cargo/bin/cargo-tauri.exe'),
        (Join-Path $Root 'tmp/ep22/cargo/bin/cargo-tauri.exe')
    )
    $onPath = Get-Command 'cargo-tauri.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) { $candidates += $onPath.Source }
    if ($env:USERPROFILE) { $candidates += (Join-Path $env:USERPROFILE '.cargo/bin/cargo-tauri.exe') }

    $seen = @{}
    foreach ($candidate in $candidates) {
        if (-not $candidate) { continue }
        $full = [IO.Path]::GetFullPath($candidate)
        $key = $full.ToLowerInvariant()
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        if (-not (Test-Path -LiteralPath $full -PathType Leaf)) { continue }
        try {
            $version = & $full --version 2>&1
            if ($LASTEXITCODE -eq 0) {
                return [pscustomobject]@{
                    Path = $full
                    Version = ([string]($version | Select-Object -First 1)).Trim()
                }
            }
        } catch { continue }
    }
    return $null
}
