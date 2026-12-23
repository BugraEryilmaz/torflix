<#
Puts the monthly upkeep of the series catalog on this computer's calendar, for
the signed-in user, or takes it off. Looks first whether it is there already.

  schedule.ps1                 say whether it is scheduled, and what happened last
  schedule.ps1 -Install        copy the tools and schedule them (first of the month, 04:00)
  schedule.ps1 -Show           print what -Install would schedule, and change nothing
  schedule.ps1 -Remove         take it off the calendar; the catalog stays
#>
param(
    [switch] $Install,
    [switch] $Show,
    [switch] $Remove,
    [ValidateRange(1, 28)] [int] $Day = 1,
    # The time of day in -Zone.
    [ValidatePattern('^\d\d:\d\d$')] [string] $At = '04:00',
    [string] $Zone = 'Europe/Zurich',
    # Series to research each month; 0 for none.
    [ValidateRange(0, 1000)] [int] $Research = 40,
    [string] $Catalog = ''
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$name = 'Torflix monthly catalog'
$tools = Join-Path $env:LOCALAPPDATA 'Torflix\catalog-tools'
$task = Get-ScheduledTask -TaskName $name -ErrorAction SilentlyContinue

if ($Remove) {
    if ($task) { Unregister-ScheduledTask -TaskName $name -Confirm:$false; "Removed '$name'." }
    else { "'$name' is not scheduled." }
    return
}
if (-not $Install -and -not $Show) {
    if (-not $task) { "'$name' is not scheduled. Schedule it with: schedule.ps1 -Install"; return }
    $info = $task | Get-ScheduledTaskInfo
    "'$name' is scheduled ($($task.State)). Next: $($info.NextRunTime). Last: $($info.LastRunTime), result $($info.LastTaskResult)."
    return
}

if ($Install) {
    $root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
    $built = Join-Path $root 'target\release\torflix-catalog.exe'
    if (-not (Test-Path $built)) {
        throw "Build it first: cargo build --release --locked -p torflix-catalog"
    }
    New-Item -ItemType Directory -Force $tools | Out-Null
    Copy-Item $built, "$PSScriptRoot\monthly.ps1", "$PSScriptRoot\monthly.md" $tools -Force
    if ($Catalog) { $env:TORFLIX_CATALOG = (New-Item -ItemType Directory -Force $Catalog).FullName }
    $exe = Join-Path $tools 'torflix-catalog.exe'
    & $exe setup --machine this --research $Research
    if ($LASTEXITCODE) { throw 'The catalog could not be set up.' }
}

# Tasks go by this computer's clock; the time is moved there from the zone.
$from = [TimeZoneInfo]::FindSystemTimeZoneById($Zone)
$there = [datetime]::ParseExact("$(Get-Date -Format 'yyyy-MM')-$('{0:00}' -f $Day) $At", 'yyyy-MM-dd HH:mm', $null)
$here = [TimeZoneInfo]::ConvertTime($there, $from, [TimeZoneInfo]::Local)
if ($here.Day -ne $Day) { throw "$At in $Zone is another day here. Choose -Zone $([TimeZoneInfo]::Local.Id) and a time of your own." }
$months = 'January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September',
    'October', 'November', 'December' | ForEach-Object { "<$_ />" }
$shell = (Get-Process -Id $PID).Path
$escape = { param($t) [Security.SecurityElement]::Escape($t) }
$arguments = "-NoProfile -NonInteractive -WindowStyle Hidden -File `"$tools\monthly.ps1`" -Scheduled"
if ($env:TORFLIX_CATALOG) { $arguments += " -Catalog `"$env:TORFLIX_CATALOG`"" }
# A missed run is made up for once (StartWhenAvailable), and a second one is
# not started beside the first (IgnoreNew).
$xml = @"
<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Brings Torflix's catalog of series up to date. See docs/catalog.md.</Description></RegistrationInfo>
  <Triggers><CalendarTrigger>
    <StartBoundary>$($here.ToString('s'))</StartBoundary>
    <ScheduleByMonth><DaysOfMonth><Day>$Day</Day></DaysOfMonth><Months>$($months -join '')</Months></ScheduleByMonth>
  </CalendarTrigger></Triggers>
  <Principals><Principal id="Author">
    <UserId>$(& $escape ([Security.Principal.WindowsIdentity]::GetCurrent().User.Value))</UserId>
    <LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <ExecutionTimeLimit>PT8H</ExecutionTimeLimit>
    <Priority>8</Priority>
  </Settings>
  <Actions Context="Author"><Exec>
    <Command>$(& $escape $shell)</Command><Arguments>$(& $escape $arguments)</Arguments>
  </Exec></Actions>
</Task>
"@
if ($Show) { $xml; return }
$verb = if ($task) { 'Changed' } else { 'Scheduled' }
Register-ScheduledTask -TaskName $name -Xml $xml -Force | Out-Null
"$verb '$name': day $Day of the month, $($here.ToString('HH:mm')) on this computer. Next: $((Get-ScheduledTaskInfo -TaskName $name).NextRunTime)"
