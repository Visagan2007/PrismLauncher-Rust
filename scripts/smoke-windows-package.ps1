param(
    [Parameter(Mandatory)]
    [string]$Executable,
    [Parameter(Mandatory)]
    [string]$Installer,
    [Parameter(Mandatory)]
    [string]$PortableZip,
    [Parameter(Mandatory)]
    [ValidateSet('x86_64', 'aarch64')]
    [string]$Architecture,
    [Parameter(Mandatory)]
    [string]$Version
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-package-common.ps1')
Assert-WindowsLauncherArchitecture -Executable $Executable -Architecture $Architecture
$expectedHost = if ($Architecture -eq 'x86_64') { 'X64' } else { 'Arm64' }
$hostArchitecture = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture
if ($hostArchitecture.ToString() -ne $expectedHost) {
    throw "Windows $Architecture smoke tests require a native $expectedHost host. Found $hostArchitecture."
}

$appKey = 'HKCU:\Software\PrismLauncherRust'
$protocolKey = 'HKCU:\Software\Classes\prism-rust'
$archiveId = 'PrismLauncherRust.InstanceArchive'
$linkId = 'PrismLauncherRust.InstallLink'
$archiveKey = "HKCU:\Software\Classes\$archiveId"
$linkKey = "HKCU:\Software\Classes\$linkId"
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\PrismLauncherRust'
$ownedKeys = @($appKey, $protocolKey, $archiveKey, $linkKey, $uninstallKey)
if ($ownedKeys | Where-Object { Test-Path -LiteralPath $_ }) {
    throw 'Use a fresh Windows profile to check install and uninstall without changing an existing installation.'
}

$scratch = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("Prism package smoke " + [guid]::NewGuid().ToString('N')))).FullName
$installed = Join-Path $scratch 'installed'
$portable = Join-Path $scratch 'portable'
$installedExe = Join-Path $installed 'PrismLauncher-Rust.exe'
$uninstaller = Join-Path $installed 'Uninstall Prism Launcher Rust.exe'
$sentinel = Join-Path $installed 'keep-me.txt'
$installerPath = (Get-Item -LiteralPath $Installer).FullName
$hash = (Get-FileHash -LiteralPath $Executable).Hash
$packageRoot = Join-Path $PSScriptRoot '..'
$noticeHashes = @{}
foreach ($notice in @('LICENSE', 'UPSTREAM-NOTICES.md')) {
    $noticeHashes[$notice] = (Get-FileHash -LiteralPath (Join-Path $packageRoot $notice)).Hash
}

function Test-Launcher([string]$Launcher) {
    if ((Get-FileHash -LiteralPath $Launcher).Hash -ne $hash) {
        throw "The package payload at $Launcher differs from the release executable."
    }
    $stdout = Join-Path $scratch 'version.txt'
    $stderr = Join-Path $scratch 'errors.txt'
    $run = Start-Process -FilePath $Launcher -ArgumentList '--version' -Wait -PassThru -WindowStyle Hidden -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $line = Get-Content -LiteralPath $stdout -TotalCount 1
    if ($run.ExitCode -ne 0 -or $line -ne "Prism Launcher (Rust) $Version") {
        throw "Unexpected version or exit status for $Launcher."
    }
}

function Test-Notices([string]$Directory) {
    foreach ($notice in $noticeHashes.Keys) {
        $noticePath = Join-Path $Directory $notice
        if (-not (Test-Path -LiteralPath $noticePath -PathType Leaf) -or
            (Get-FileHash -LiteralPath $noticePath).Hash -ne $noticeHashes[$notice]) {
            throw "The package notice at $noticePath is missing or differs from the repository copy."
        }
    }
}

function Assert-RegistryValue([string]$Path, [string]$Name, [string]$Expected) {
    $key = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
    if (-not $key -or $null -eq $key.GetValue($Name) -or $key.GetValue($Name) -ne $Expected) {
        throw "The installer did not set registry value '$Name' at $Path."
    }
}

try {
    Expand-Archive -LiteralPath $PortableZip -DestinationPath $portable
    if (-not (Test-Path -LiteralPath (Join-Path $portable 'portable.txt') -PathType Leaf)) {
        throw 'The portable ZIP is missing portable.txt.'
    }
    Test-Notices $portable
    Test-Launcher (Join-Path $portable 'PrismLauncher-Rust.exe')

    # NSIS reads the entire remainder of the command line as the /D path.
    $run = Start-Process -FilePath $installerPath -ArgumentList @('/S', "/D=$installed") -Wait -PassThru -WindowStyle Hidden
    if ($run.ExitCode -ne 0) { throw "Silent installer returned $($run.ExitCode)." }
    Test-Notices $installed
    Test-Launcher $installedExe
    $command = '"' + $installedExe + '" --open-archive "%1"'
    foreach ($key in @($protocolKey, $archiveKey, $linkKey)) {
        Assert-RegistryValue "$key\shell\open\command" '' $command
    }
    $protocolError = Join-Path $scratch 'protocol-errors.txt'
    $incompleteLink = 'prism-rust://import'
    $previousDataDir = $env:PRISM_RUST_DIR
    try {
        $env:PRISM_RUST_DIR = Join-Path $scratch 'protocol-profile'
        $run = Start-Process -FilePath $installedExe -ArgumentList "--open-archive `"$incompleteLink`"" -PassThru -WindowStyle Hidden -RedirectStandardError $protocolError
        if (-not $run.WaitForExit(10000)) {
            Stop-Process -InputObject $run -ErrorAction SilentlyContinue
            throw 'The launcher did not reject the incomplete Prism import link.'
        }
        if ($run.ExitCode -ne 1 -or
            -not (Select-String -LiteralPath $protocolError -SimpleMatch "Invalid import link: missing 'url' parameter." -Quiet)) {
            throw 'The installed launcher did not return the expected Prism protocol error.'
        }

        $dispatch = Start-Process -FilePath $incompleteLink -PassThru -WindowStyle Hidden
        if ($null -eq $dispatch) {
            throw 'Windows Shell did not start the registered Prism protocol handler.'
        }
        if (-not $dispatch.WaitForExit(10000)) {
            Stop-Process -InputObject $dispatch -ErrorAction SilentlyContinue
            throw 'The Prism protocol handler did not reject the incomplete link.'
        }
        if ($dispatch.ExitCode -ne 1) {
            throw "The Prism protocol handler returned unexpected exit code $($dispatch.ExitCode)."
        }
    } finally {
        $env:PRISM_RUST_DIR = $previousDataDir
    }
    foreach ($extension in @('.mrpack', '.zip')) {
        Assert-RegistryValue "HKCU:\Software\Classes\$extension\OpenWithProgids" $archiveId ''
        Assert-RegistryValue "$appKey\Capabilities\FileAssociations" $extension $archiveId
    }
    foreach ($scheme in @('prism-rust', 'prismlauncher', 'modrinth', 'curseforge')) {
        Assert-RegistryValue "$appKey\Capabilities\URLAssociations" $scheme $linkId
    }
    Set-Content -LiteralPath $sentinel -Value 'Keep this unrelated file.'
} finally {
    if (Test-Path -LiteralPath $uninstaller -PathType Leaf) {
        $run = Start-Process -FilePath $uninstaller -ArgumentList '/S' -Wait -PassThru -WindowStyle Hidden
        if ($run.ExitCode -ne 0) { throw "Silent uninstaller returned $($run.ExitCode)." }
    }
}
if ((Test-Path -LiteralPath $installedExe) -or (Test-Path -LiteralPath $uninstaller) -or
    ($ownedKeys | Where-Object { Test-Path -LiteralPath $_ }) -or
    -not (Test-Path -LiteralPath $sentinel -PathType Leaf)) {
    throw 'Uninstall failed to remove the app and registrations or removed unrelated data.'
}
foreach ($extension in @('.mrpack', '.zip')) {
    $key = Get-Item -LiteralPath "HKCU:\Software\Classes\$extension\OpenWithProgids" -ErrorAction SilentlyContinue
    if ($key -and $key.GetValueNames() -contains $archiveId) {
        throw "Uninstall left the $extension Open With entry."
    }
}
Write-Output 'Windows installer and portable package smoke checks passed.'
