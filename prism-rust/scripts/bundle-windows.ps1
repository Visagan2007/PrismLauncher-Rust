<#
.SYNOPSIS
    Builds and bundles Prism Rust for Windows.

.PARAMETER Debug
    Build in debug mode instead of release mode.
#>
[CmdletBinding()]
param(
    [switch]$Debug
)

$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Definition
$projectDir = Resolve-Path "$scriptDir\.."
Set-Location $projectDir

$profile = if ($Debug) { "debug" } else { "release" }
$appName = if ($Debug) { "Prism Rust Debug" } else { "Prism Rust" }

# Locate cargo
$cargo = Get-Command cargo -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1
if (-not $cargo) {
    $userCargo = "$env:USERPROFILE\.cargo\bin\cargo.exe"
    if (Test-Path $userCargo) {
        $cargo = $userCargo
    } else {
        Write-Error "cargo was not found on PATH or in $env:USERPROFILE\.cargo\bin. Please install Rust from https://rustup.rs."
        exit 1
    }
}

Write-Host "Building $appName ($profile)..." -ForegroundColor Cyan
if ($Debug) {
    & $cargo build --locked
} else {
    & $cargo build --locked --release
}

if ($LASTEXITCODE -ne 0) {
    Write-Error "Cargo build failed with exit code $LASTEXITCODE"
    exit $LASTEXITCODE
}

$targetDir = "$projectDir\target\$profile"
$exePath = "$targetDir\prism-rust.exe"

if (-not (Test-Path $exePath)) {
    Write-Error "Executable not found at $exePath"
    exit 1
}

$bundleDir = "$targetDir\bundle\windows\$appName"
if (Test-Path $bundleDir) {
    Remove-Item -Recurse -Force $bundleDir
}
New-Item -ItemType Directory -Force -Path $bundleDir | Out-Null

Copy-Item $exePath -Destination "$bundleDir\prism-rust.exe"
if (Test-Path "$projectDir\assets") {
    Copy-Item -Recurse "$projectDir\assets" -Destination "$bundleDir\assets"
}

Write-Host "`nSuccessfully created Windows bundle at:" -ForegroundColor Green
Write-Host "  $bundleDir\prism-rust.exe" -ForegroundColor Yellow
