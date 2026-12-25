# Downloads the pinned yt-dlp for this platform, checks it and unpacks it into
# -Out, as `torflix-release bundle --yt-dlp` takes it. Trailers need it: see
# docs/desktop-updates.md. Run it again and it does nothing.
param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'

$pin = Get-Content (Join-Path $PSScriptRoot 'pin.json') -Raw | ConvertFrom-Json
$package = $IsWindows ? $pin.windows : $pin.macos
if (Test-Path $Out) { return }
$partial = "$Out.partial"
Remove-Item $partial, "$partial.zip" -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $partial | Out-Null
Invoke-WebRequest "https://github.com/yt-dlp/yt-dlp/releases/download/$($pin.version)/$($package.file)" -OutFile "$partial.zip"
$hash = (Get-FileHash "$partial.zip" -Algorithm SHA256).Hash
if ($hash -ne $package.sha256) { throw "yt-dlp checksum mismatch: $hash" }
if ($IsWindows) {
    # Windows' own: Git's tar reads no zip files.
    & "$env:SystemRoot\System32\tar.exe" -xf "$partial.zip" -C $partial
    if ($LASTEXITCODE) { throw "tar failed: $LASTEXITCODE" }
}
else {
    ditto -x -k "$partial.zip" "$partial.both"
    if ($LASTEXITCODE) { throw "ditto failed: $LASTEXITCODE" }
    # Its libraries come for both kinds of Mac, and Torflix's package is for
    # Apple silicon alone. The program itself carries its scripts behind its
    # code, so it stays whole.
    ditto --arch arm64 "$partial.both/_internal" "$partial/_internal"
    if ($LASTEXITCODE) { throw "ditto failed: $LASTEXITCODE" }
    Copy-Item "$partial.both/yt-dlp_macos" $partial
    Remove-Item "$partial.both" -Recurse -Force
}
Remove-Item "$partial.zip"
Move-Item $partial $Out
