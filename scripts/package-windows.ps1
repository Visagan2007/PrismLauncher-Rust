param(
    [Parameter(Mandatory)]
    [string]$Executable,
    [Parameter(Mandatory)]
    [string]$OutputDirectory,
    [Parameter(Mandatory)]
    [ValidateSet('x86_64', 'aarch64')]
    [string]$Architecture,
    [Parameter(Mandatory)]
    [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$')]
    [string]$Version,
    [string]$MakeNsis,
    [switch]$PortableOnly
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-package-common.ps1')
$launcher = (Get-Item -LiteralPath $Executable).FullName
Assert-WindowsLauncherArchitecture -Executable $launcher -Architecture $Architecture
$packageRoot = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
$output = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName
$base = "PrismLauncher-Rust-windows-$Architecture"
$installer = Join-Path $output "$base-setup.exe"
$portable = Join-Path $output "$base-portable.zip"
$script = Join-Path $PSScriptRoot 'windows-installer.nsi'

if (-not $PortableOnly -and -not $MakeNsis) {
    $compiler = Get-Command makensis.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($compiler) {
        $MakeNsis = $compiler.Source
    } else {
        $MakeNsis = @(${env:ProgramFiles(x86)}, $env:ProgramFiles) |
            Where-Object { $_ } |
            ForEach-Object { Join-Path $_ 'NSIS\makensis.exe' } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
            Select-Object -First 1
    }
}
if (-not $PortableOnly) {
    if (-not $MakeNsis) {
        throw 'NSIS is required to build the Windows installer. Install NSIS or pass -MakeNsis.'
    }
    & $MakeNsis "/DLAUNCHER_PATH=$launcher" "/DPACKAGE_ROOT=$packageRoot" "/DAPP_VERSION=$Version" "/DINSTALLER_PATH=$installer" $script
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $installer -PathType Leaf)) {
        throw "NSIS failed to build $installer."
    }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$stagingZip = Join-Path $output ('.portable-' + [guid]::NewGuid().ToString('N') + '.zip')
try {
    $zip = [System.IO.Compression.ZipFile]::Open($stagingZip, 'Create')
    try {
        $compression = [System.IO.Compression.CompressionLevel]::Optimal
        if ([Enum]::IsDefined([System.IO.Compression.CompressionLevel], 'SmallestSize')) {
            $compression = [System.IO.Compression.CompressionLevel]::SmallestSize
        }
        [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $launcher, 'PrismLauncher-Rust.exe', $compression) | Out-Null
        foreach ($notice in @('LICENSE', 'UPSTREAM-NOTICES.md')) {
            [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $packageRoot $notice), $notice, $compression) | Out-Null
        }
        $zip.CreateEntry('portable.txt') | Out-Null
    } finally {
        $zip.Dispose()
    }
    Move-Item -LiteralPath $stagingZip -Destination $portable -Force
} finally {
    if (Test-Path -LiteralPath $stagingZip) {
        Remove-Item -LiteralPath $stagingZip
    }
}
if (-not $PortableOnly) { Write-Output $installer }
Write-Output $portable
