function Assert-WindowsLauncherArchitecture {
    param(
        [Parameter(Mandatory)]
        [string]$Executable,
        [Parameter(Mandatory)]
        [ValidateSet('x86_64', 'aarch64')]
        [string]$Architecture
    )

    $launcher = (Get-Item -LiteralPath $Executable).FullName
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($launcher))
    try {
        if ($reader.BaseStream.Length -lt 64 -or $reader.ReadUInt16() -ne 0x5A4D) {
            throw "Expected a Windows executable at $launcher."
        }
        $reader.BaseStream.Position = 0x3C
        $header = $reader.ReadUInt32()
        if ($header -lt 64 -or $header -gt $reader.BaseStream.Length - 26) {
            throw "Invalid PE header in $launcher."
        }
        $reader.BaseStream.Position = $header
        $expectedMachine = if ($Architecture -eq 'x86_64') { 0x8664 } else { 0xAA64 }
        if ($reader.ReadUInt32() -ne 0x00004550 -or $reader.ReadUInt16() -ne $expectedMachine) {
            throw "The launcher executable does not match Windows $Architecture."
        }
        $reader.BaseStream.Position = $header + 20
        $optionalHeaderSize = $reader.ReadUInt16()
        $characteristics = $reader.ReadUInt16()
        if ($optionalHeaderSize -lt 112 -or $header + 24 + $optionalHeaderSize -gt $reader.BaseStream.Length -or
            ($characteristics -band 0x0002) -eq 0 -or ($characteristics -band 0x2000) -ne 0 -or
            $reader.ReadUInt16() -ne 0x020B) {
            throw "Expected a runnable 64-bit Windows executable at $launcher."
        }
    } finally {
        $reader.Dispose()
    }
}
