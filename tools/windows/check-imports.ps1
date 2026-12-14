# Fails if a packaged binary needs the Visual C++ redistributable, which a
# clean Windows does not have. The build machines have it, so starting the
# package there cannot show this. Reads each PE file's import table.
param([Parameter(Mandatory)][string[]]$Paths)
$ErrorActionPreference = 'Stop'

function Get-Imports([string]$Path) {
    $d = [IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($d, 0x3c)
    $sections = [BitConverter]::ToUInt16($d, $pe + 6)
    $optional = [BitConverter]::ToUInt16($d, $pe + 20)
    $o = $pe + 24
    $plus = [BitConverter]::ToUInt16($d, $o) -eq 0x20b
    $count = [BitConverter]::ToUInt32($d, $o + $(if ($plus) { 108 } else { 92 }))
    $dirs = $o + $(if ($plus) { 112 } else { 96 })
    $offset = {
        param($rva)
        for ($i = 0; $i -lt $sections; $i++) {
            $s = $o + $optional + $i * 40
            $va = [BitConverter]::ToUInt32($d, $s + 12)
            $size = [Math]::Max([BitConverter]::ToUInt32($d, $s + 8), [BitConverter]::ToUInt32($d, $s + 16))
            if ($rva -ge $va -and $rva -lt $va + $size) { return $rva - $va + [BitConverter]::ToUInt32($d, $s + 20) }
        }
        throw "RVA $rva is outside every section of $Path"
    }
    # Ordinary imports (directory 1, 20-byte entries, name at +12) and
    # delay-loaded ones (directory 13, 32-byte entries, name at +4).
    foreach ($table in @(@{ Index = 1; Size = 20; Name = 12 }, @{ Index = 13; Size = 32; Name = 4 })) {
        if ($table.Index -ge $count) { continue }
        $rva = [BitConverter]::ToUInt32($d, $dirs + 8 * $table.Index)
        if ($rva -eq 0) { continue }
        $p = & $offset $rva
        while (($name = [BitConverter]::ToUInt32($d, $p + $table.Name)) -ne 0) {
            $q = & $offset $name
            $end = [Array]::IndexOf($d, [byte]0, $q)
            [Text.Encoding]::ASCII.GetString($d, $q, $end - $q)
            $p += $table.Size
        }
    }
}

$failed = $false
foreach ($path in $Paths) {
    $redist = @(Get-Imports $path | Where-Object { $_ -match '^(vcruntime|msvcp|msvcr|concrt|vccorlib)\d' })
    if ($redist) {
        Write-Output "$(Split-Path $path -Leaf) needs the Visual C++ redistributable: $($redist -join ', ')"
        $failed = $true
    }
}
if ($failed) { exit 1 }
Write-Output "No Visual C++ redistributable needed: $(($Paths | ForEach-Object { Split-Path $_ -Leaf }) -join ', ')"
exit 0
