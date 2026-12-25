# Pins the newest yt-dlp release in pin.json. Run it before each Torflix
# release: YouTube changes, and an old yt-dlp stops working. With -Check it
# changes nothing and fails if the pin is not the newest, which is how the
# release workflow refuses to publish a stale one.
param([switch]$Check)
$ErrorActionPreference = 'Stop'

$file = Join-Path $PSScriptRoot 'pin.json'
$pin = Get-Content $file -Raw | ConvertFrom-Json
$headers = $env:GH_TOKEN ? @{ Authorization = "Bearer $env:GH_TOKEN" } : @{}
$latest = (Invoke-RestMethod 'https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest' -Headers $headers).tag_name
if ($latest -eq $pin.version) {
    Write-Output "yt-dlp $latest is the newest"
    return
}
if ($Check) {
    throw "yt-dlp $latest is out and this release would carry $($pin.version). Run tools/yt-dlp/renew.ps1, try a trailer, merge that, and tag again."
}
$sums = Invoke-RestMethod "https://github.com/yt-dlp/yt-dlp/releases/download/$latest/SHA2-256SUMS"
if ($sums -is [byte[]]) { $sums = [Text.Encoding]::UTF8.GetString($sums) }
foreach ($package in $pin.windows, $pin.macos) {
    $line = $sums -split "`n" | Where-Object { $_.Trim().EndsWith("  $($package.file)") }
    if (@($line).Count -ne 1) { throw "yt-dlp $latest does not list $($package.file)" }
    $package.sha256 = $line.Trim().Split(' ')[0]
}
$pin.version = $latest
Set-Content $file ($pin | ConvertTo-Json)
Write-Output "Pinned yt-dlp $latest"
