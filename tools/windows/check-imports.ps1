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
    $dirs = $o + $(if ([BitConverter]::ToUInt16($d, $o) -eq 0x20b) { 112 } else { 96 })
    $table = [BitConverter]::ToUInt32($d, $dirs + 8)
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
    $p = & $offset $table
    while (($name = [BitConverter]::ToUInt32($d, $p + 12)) -ne 0) {
        $q = & $offset $name
        $end = [Array]::IndexOf($d, [byte]0, $q)
        [Text.Encoding]::ASCII.GetString($d, $q, $end - $q)
        $p += 20
    }
}

$failed = $false
foreach ($path in $Paths) {
    $redist = @(Get-Imports $path | Where-Object { $_ -match '^(vcruntime|msvcp|concrt|vccorlib)' })
    if ($redist) {
        Write-Output "$(Split-Path $path -Leaf) needs the Visual C++ redistributable: $($redist -join ', ')"
        $failed = $true
    }
}
if ($failed) { exit 1 }
Write-Output "No Visual C++ redistributable needed: $(($Paths | ForEach-Object { Split-Path $_ -Leaf }) -join ', ')"
exit 0
