<#
.SYNOPSIS
    Records source, dependency, executable and isolated startup measurements.
.DESCRIPTION
    Run with the same sample count on baseline and candidate Release binaries.
    Source and dependency metrics describe the current checkout.
    The launcher reports completion of initialization via its --alive marker.
    Each sample uses a fresh data directory under the selected output directory.
#>
param(
    [Parameter(Mandatory)]
    [string]$Executable,
    [string]$OutputDirectory = 'target/optimization-audit',
    [ValidateRange(0, 30)]
    [int]$Samples = 5,
    [ValidateRange(1, 60)]
    [int]$IdleSeconds = 3,
    [switch]$InitializedProfile,
    [switch]$QuietProfile,
    [switch]$SortByLastLaunch,
    [switch]$MeasureAccessibleReady,
    [ValidateRange(0, 1000)]
    [int]$FixtureInstances = 0,
    [string]$BundleDirectory,
    [long]$MaxExecutableBytes = 0
)

$ErrorActionPreference = 'Stop'
if ($QuietProfile -and -not $InitializedProfile) {
    throw 'Quiet profile measurements require -InitializedProfile.'
}
if ($SortByLastLaunch -and -not $InitializedProfile) {
    throw 'Last-launch sorting requires -InitializedProfile.'
}
if ($MeasureAccessibleReady) {
    if (-not $InitializedProfile -or -not $QuietProfile) {
        throw 'Accessible readiness measurement requires the initialized English quiet profile.'
    }
    Add-Type -AssemblyName UIAutomationClient
    Add-Type -AssemblyName UIAutomationTypes
    $readyCondition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, 'Add Instance')
}
$exe = (Get-Item -LiteralPath $Executable).FullName
$exeBytes = (Get-Item -LiteralPath $exe).Length
if ($MaxExecutableBytes -gt 0 -and $exeBytes -gt $MaxExecutableBytes) {
    throw "Executable is $exeBytes bytes; budget is $MaxExecutableBytes bytes."
}
$output = (New-Item -ItemType Directory -Force -Path $OutputDirectory).FullName
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).ProviderPath
$sources = @(Get-ChildItem -LiteralPath (Join-Path $repo 'src') -File -Recurse -Filter '*.rs')
$sources += Get-Item -LiteralPath (Join-Path $repo 'build.rs')
$lines = 0
$nonblank = 0
$functions = 0
$normalizedBytes = 0
$windows = [Collections.Generic.Dictionary[string, int]]::new([StringComparer]::Ordinal)
$eligibleWindows = 0
foreach ($source in $sources) {
    $linesInFile = [IO.File]::ReadAllLines($source.FullName)
    $normalizedBytes += [Text.Encoding]::UTF8.GetByteCount([IO.File]::ReadAllText($source.FullName).Replace("`r`n", "`n"))
    $lines += $linesInFile.Count
    $nonblank += @($linesInFile | Where-Object { $_.Trim() }).Count
    $functions += @($linesInFile | Where-Object { $_ -match '^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+\w+' }).Count
    # Exact overlapping ten-line windows provide a repeatable duplication
    # screen. Short and comment-only fragments are excluded.
    $trimmed = [Collections.Generic.List[string]]::new()
    foreach ($line in $linesInFile) {
        $stripped = $line.Trim()
        if ($stripped -and -not $stripped.StartsWith('//')) { $trimmed.Add($stripped) }
    }
    for ($i = 0; $i -le $trimmed.Count - 10; $i++) {
        $fragment = [string]::Join("`n", $trimmed.GetRange($i, 10))
        if ($fragment.Length - 9 -le 250) { continue }
        $eligibleWindows++
        $count = 0
        if ($windows.TryGetValue($fragment, [ref]$count)) {
            $windows[$fragment] = $count + 1
        } else {
            $windows.Add($fragment, 1)
        }
    }
}

Push-Location $repo
try {
    $tree = @(cargo tree --locked --edges normal --prefix none --format '{p}')
    if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
    $packages = @($tree | ForEach-Object { $_ -replace ' \(\*\)$', '' } | Sort-Object -Unique)
    $version = @(rustc -Vv)
    $commit = git rev-parse HEAD
} finally {
    Pop-Location
}

$samplesOut = @()
for ($index = 1; $index -le $Samples; $index++) {
    $profile = (New-Item -ItemType Directory -Path (Join-Path $output ('profile-' + [guid]::NewGuid().ToString('N')))).FullName
    if ($InitializedProfile) {
        # Seed an empty returning-user profile without requiring external
        # accounts, Java installations or live service credentials.
        $preferences = [ordered]@{
            setup_completed = $true
            skip_java_wizard = $true
            asked_about_automatic_java = $true
            quit_launcher_on_close = $true
        }
        if ($QuietProfile) {
            # Exercise the existing settings for a reproducible idle workload.
            $preferences.show_news_toolbar = $false
            $preferences.check_updates = $false
            $preferences.language = 'en_US'
            $translations = (New-Item -ItemType Directory -Path (Join-Path $profile 'translations')).FullName
            [IO.File]::WriteAllText((Join-Path $translations 'index_v2.json'), '{"file_type":"MMC-TRANSLATION-INDEX","version":2,"languages":{}}')
        }
        if ($SortByLastLaunch) {
            $preferences.instance_sorting = 'By last launched'
        }
        [IO.File]::WriteAllText((Join-Path $profile 'prism-rust.json'), ($preferences | ConvertTo-Json -Compress))
    }
    for ($n = 1; $n -le $FixtureInstances; $n++) {
        $name = 'Fixture-{0:D4}' -f $n
        $instance = (New-Item -ItemType Directory -Force -Path (Join-Path $profile "instances/$name")).FullName
        $uuid = '{0:x32}' -f $n
        $config = "[General]`nname=$name`niconKey=default`nuuid=$uuid`n"
        if ($SortByLastLaunch) { $config += "lastLaunchTime=$n`n" }
        [IO.File]::WriteAllText((Join-Path $instance 'instance.cfg'), $config)
        [IO.File]::WriteAllText((Join-Path $instance 'mmc-pack.json'), '{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}')
    }
    $marker = Join-Path $profile 'live.check'
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $process = Start-Process -FilePath $exe -WorkingDirectory $profile -ArgumentList @('--dir', ('"' + $profile + '"'), '--alive', '--show-window') -PassThru -WindowStyle Hidden
    try {
        while (-not (Test-Path -LiteralPath $marker)) {
            $process.Refresh()
            if ($process.HasExited) { throw "Launcher exited before --alive ($($process.ExitCode)); profile: $profile" }
            if ($watch.Elapsed.TotalSeconds -ge 60) { throw "Launcher initialization timed out; profile: $profile" }
            Start-Sleep -Milliseconds 10
        }
        $startupMs = $watch.Elapsed.TotalMilliseconds
        $process.Refresh()
        $startupWorkingSet = $process.WorkingSet64
        $startupPrivateBytes = $process.PrivateMemorySize64
        $startupCpuMs = $process.TotalProcessorTime.TotalMilliseconds
        $accessibleReadyMs = $null
        $accessibleReadyCpuMs = $null
        $accessibleReadyPrivateBytes = $null
        if ($MeasureAccessibleReady) {
            # The startup marker precedes first-frame presentation. Measure
            # separately until the enabled main-window control is exposed.
            while ($null -eq $accessibleReadyMs) {
                $process.Refresh()
                if ($process.HasExited -or $watch.Elapsed.TotalSeconds -ge 60) {
                    throw "Launcher did not expose the main-window control; profile: $profile"
                }
                if ($process.MainWindowHandle -ne [IntPtr]::Zero) {
                    try {
                        $element = [System.Windows.Automation.AutomationElement]::FromHandle($process.MainWindowHandle)
                        $ready = $element.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $readyCondition)
                        if ($ready -and $ready.Current.IsEnabled) {
                            $accessibleReadyMs = [math]::Round($watch.Elapsed.TotalMilliseconds, 2)
                            $process.Refresh()
                            $accessibleReadyCpuMs = [math]::Round($process.TotalProcessorTime.TotalMilliseconds, 2)
                            $accessibleReadyPrivateBytes = $process.PrivateMemorySize64
                        }
                    } catch [System.Windows.Automation.ElementNotAvailableException] {
                        # The first native viewport may still be initializing.
                    }
                }
                if ($null -eq $accessibleReadyMs) { Start-Sleep -Milliseconds 10 }
            }
        }
        Start-Sleep -Seconds $IdleSeconds
        $process.Refresh()
        if ($process.HasExited) { throw "Launcher exited after initialization; profile: $profile" }
        $cpuStart = $process.TotalProcessorTime.TotalMilliseconds
        $idleWatch = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds $IdleSeconds
        $process.Refresh()
        $cpuMs = $process.TotalProcessorTime.TotalMilliseconds - $cpuStart
        $idleMs = $idleWatch.Elapsed.TotalMilliseconds
        $sample = [ordered]@{
            Sample = $index
            StartupMs = [math]::Round($startupMs, 2)
            StartupWorkingSetBytes = $startupWorkingSet
            StartupPrivateBytes = $startupPrivateBytes
            StartupCpuMs = [math]::Round($startupCpuMs, 2)
            AccessibleReadyMs = $accessibleReadyMs
            AccessibleReadyCpuMs = $accessibleReadyCpuMs
            AccessibleReadyPrivateBytes = $accessibleReadyPrivateBytes
            IdleWorkingSetBytes = $process.WorkingSet64
            IdlePrivateBytes = $process.PrivateMemorySize64
            PeakWorkingSetBytes = $process.PeakWorkingSet64
            IdleCpuMs = [math]::Round($cpuMs, 2)
            IdleWallMs = [math]::Round($idleMs, 2)
            Threads = $process.Threads.Count
            GracefulExit = $false
            ShutdownMs = $null
        }
        # Fresh profiles may open a setup wizard. Its close action can return
        # to the main window, so allow the main window to close afterward.
        $shutdownWatch = [Diagnostics.Stopwatch]::StartNew()
        while (-not $process.HasExited -and $shutdownWatch.Elapsed.TotalSeconds -lt 10) {
            $process.Refresh()
            if ($process.HasExited) { break }
            $process.CloseMainWindow() | Out-Null
            if ($process.WaitForExit(1000)) {
                $sample.GracefulExit = $process.ExitCode -eq 0
                $sample.ShutdownMs = [math]::Round($shutdownWatch.Elapsed.TotalMilliseconds, 2)
                break
            }
        }
        $samplesOut += [pscustomobject]$sample
    } finally {
        if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
        $process.Dispose()
    }
}

$sections = [ordered]@{}
$reader = [IO.BinaryReader]::new([IO.File]::OpenRead($exe))
try {
    $reader.BaseStream.Position = 0x3c
    $peOffset = $reader.ReadUInt32()
    $reader.BaseStream.Position = $peOffset
    if ($reader.ReadUInt32() -ne 0x00004550) { throw "Invalid PE file: $exe" }
    $reader.BaseStream.Position = $peOffset + 6
    $sectionCount = $reader.ReadUInt16()
    $reader.BaseStream.Position = $peOffset + 20
    $optionalSize = $reader.ReadUInt16()
    for ($i = 0; $i -lt $sectionCount; $i++) {
        $offset = $peOffset + 24 + $optionalSize + 40 * $i
        $reader.BaseStream.Position = $offset
        $name = [Text.Encoding]::ASCII.GetString($reader.ReadBytes(8)).TrimEnd([char]0)
        $reader.BaseStream.Position = $offset + 16
        $sections[$name] = $reader.ReadUInt32()
    }
} finally {
    $reader.Dispose()
}

$bundle = $null
if ($BundleDirectory) {
    $bundleFiles = @(Get-ChildItem -LiteralPath $BundleDirectory -File -Recurse)
    $bundle = [ordered]@{
        Directory = (Resolve-Path -LiteralPath $BundleDirectory).ProviderPath
        FileCount = $bundleFiles.Count
        Bytes = ($bundleFiles | Measure-Object Length -Sum).Sum
    }
}

$report = [ordered]@{
    Commit = $commit
    Rustc = $version
    Executable = $exe
    ExecutableBytes = $exeBytes
    ExecutableSha256 = (Get-FileHash -LiteralPath $exe).Hash
    PeSectionRawBytes = $sections
    Bundle = $bundle
    SourceFiles = $sources.Count
    SourceBytes = ($sources | Measure-Object Length -Sum).Sum
    NormalizedSourceBytes = $normalizedBytes
    PhysicalLines = $lines
    NonblankLines = $nonblank
    FunctionDeclarations = $functions
    DuplicationEligibleWindows = $eligibleWindows
    DuplicateWindowOccurrences = $eligibleWindows - $windows.Count
    DistinctDuplicateWindows = @($windows.Values | Where-Object { $_ -gt 1 }).Count
    HostNormalPackagesIncludingRoot = $packages.Count
    LockfilePackages = @(Select-String -LiteralPath (Join-Path $repo 'Cargo.lock') -Pattern '^\[\[package\]\]').Count
    InitializedProfile = [bool]$InitializedProfile
    QuietProfile = [bool]$QuietProfile
    SortByLastLaunch = [bool]$SortByLastLaunch
    MeasureAccessibleReady = [bool]$MeasureAccessibleReady
    FixtureInstances = $FixtureInstances
    Samples = $samplesOut
}
$report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $output 'metrics.json') -Encoding UTF8
$report | ConvertTo-Json -Depth 5
