<#
.SYNOPSIS
    Builds and bundles Prism Rust for Windows.

.PARAMETER Debug
    Build in debug mode instead of release mode.
#>
param(
    [switch]$Debug
)

$ErrorActionPreference = "Stop"

$scriptDir = $PSScriptRoot
$projectDir = (Resolve-Path (Join-Path $scriptDir "..")).ProviderPath

Push-Location $projectDir
try {
    $buildProfile = if ($Debug) { "debug" } else { "release" }
    $appName = if ($Debug) { "Prism Launcher (Rust) Debug" } else { "Prism Launcher (Rust)" }
    $exeName = "PrismLauncher-Rust.exe"

    # Locate cargo
    $cargo = Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty Source -First 1
    if (-not $cargo) {
        $userCargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
        if (Test-Path $userCargo) {
            $cargo = $userCargo
        } else {
            Write-Error "cargo was not found on PATH or in $env:USERPROFILE\.cargo\bin. Please install Rust from https://rustup.rs." -ErrorAction Continue
            exit 1
        }
    }

    Write-Host "Building $appName ($buildProfile)..." -ForegroundColor Cyan

    # Cargo writes normal build progress to stderr; avoid NativeCommandError in Windows PowerShell 5.1
    $prevErrorAction = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        if ($Debug) {
            & $cargo build --locked
        } else {
            # Full LTO is validated on the native Windows x64 MSVC release.
            # Keep the ordinary Release profile for other targets.
            if ((& $cargo -vV) -contains "host: x86_64-pc-windows-msvc" -and
                (-not $env:CARGO_BUILD_TARGET -or $env:CARGO_BUILD_TARGET -eq "x86_64-pc-windows-msvc")) {
                $previousLto = $env:CARGO_PROFILE_RELEASE_LTO
                try {
                    $env:CARGO_PROFILE_RELEASE_LTO = "fat"
                    & $cargo build --locked --release --config (Join-Path $scriptDir "windows-x64-release.toml")
                } finally {
                    $env:CARGO_PROFILE_RELEASE_LTO = $previousLto
                }
            } else {
                & $cargo build --locked --release
            }
        }
        $buildExitCode = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }

    if ($buildExitCode -ne 0) {
        Write-Error "Cargo build failed with exit code $buildExitCode" -ErrorAction Continue
        exit $buildExitCode
    }

    $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $projectDir "target" }
    $targetDir = Join-Path $targetRoot $buildProfile
    $exePath = Join-Path $targetDir $exeName

    if (-not (Test-Path $exePath)) {
        Write-Error "Executable not found at $exePath" -ErrorAction Continue
        exit 1
    }

    $bundleDir = Join-Path $targetDir "bundle\windows\$appName"
    if (Test-Path -LiteralPath $bundleDir) {
        $resolvedBundle = (Resolve-Path -LiteralPath $bundleDir).ProviderPath
        $expectedBundle = Join-Path (Resolve-Path -LiteralPath $targetDir).ProviderPath "bundle\windows\$appName"
        if ($resolvedBundle -ne $expectedBundle) {
            throw "Bundle directory resolved outside its expected location."
        }
        Remove-Item -LiteralPath $resolvedBundle -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null

    $bundledExePath = Join-Path $bundleDir $exeName
    Copy-Item $exePath -Destination $bundledExePath
    foreach ($noticeFile in @("LICENSE", "UPSTREAM-NOTICES.md")) {
        $noticePath = Join-Path $projectDir $noticeFile
        if (-not (Test-Path $noticePath)) {
            Write-Error "Required legal notice not found at $noticePath" -ErrorAction Continue
            exit 1
        }
        Copy-Item $noticePath -Destination (Join-Path $bundleDir $noticeFile)
    }
    # Launcher artwork is compiled into the executable. Match the installer
    # and portable ZIP payload instead of copying the source asset tree.

    Write-Host "`nSuccessfully created Windows bundle at:" -ForegroundColor Green
    Write-Host "  $bundledExePath" -ForegroundColor Yellow
} finally {
    Pop-Location
}
