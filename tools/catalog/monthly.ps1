<#
Runs the monthly upkeep of the series catalog: first what needs no agent, then
research within the budget of config.json, then an index with what came of it.
schedule.ps1 puts it on the calendar; it can be run by hand just the same.
#>
param(
    # The folder of the catalog; the app's own when left out.
    [string] $Catalog = '',
    # Minutes the research agent may take before it is stopped.
    [int] $AgentMinutes = 120,
    # The model of the agent; its own default when left out.
    [string] $Model = '',
    # Read changes even if this month is done.
    [switch] $Force,
    # Only what needs no agent.
    [switch] $NoResearch,
    # Started by the calendar: only on the machine config.json names.
    [switch] $Scheduled
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$here = $PSScriptRoot
$exe = Join-Path $here 'torflix-catalog.exe'
if (-not (Test-Path $exe)) { $exe = Join-Path $here '../../target/release/torflix-catalog.exe' }
if (-not (Test-Path $exe)) { $exe = 'torflix-catalog' }
if ($Catalog) { $env:TORFLIX_CATALOG = $Catalog }
# Names are in every script there is.
$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)

$status = & $exe status | Out-String
if ($LASTEXITCODE) { throw "torflix-catalog status failed" }
$status = $status | ConvertFrom-Json
if ($Scheduled -and $status.config.machine -ne $status.this_machine) {
    throw "This machine is not the one that keeps the catalog; see 'torflix-catalog setup'."
}
$folder = $status.folder
$stamp = Get-Date -Format 'yyyy-MM-dd-HHmmss'
$work = Join-Path $folder "research/$stamp"
$log = Join-Path $folder "reports/$stamp-monthly.log"
New-Item -ItemType Directory -Force (Join-Path $work 'records'), (Split-Path $log) | Out-Null

function Say([string] $text) {
    "$(Get-Date -Format 'HH:mm:ss') $text" | Tee-Object -FilePath $log -Append | Write-Host
}

$env:TORFLIX_CATALOG_TOKEN = "monthly-$stamp-$PID"
& $exe begin *>> $log
if ($LASTEXITCODE) {
    Say 'Another run is under way, or the catalog cannot be opened. Nothing was done.'
    exit 1
}
$failed = $false
$began = Get-Date
try {
    Say 'Reading what changed'
    $given = @('run')
    if ($Force) { $given += '--force' }
    & $exe @given *>> $log
    if ($LASTEXITCODE) {
        # What was there stays, and research can go on with it.
        $failed = $true
        Say 'Reading what changed did not end well; the next run goes on from there.'
    }
    # The agent is told by this that the first steps are done, and how they went.
    $told = Get-ChildItem (Join-Path $folder 'reports') -Filter '*.md' |
        Where-Object { $_.Name -notlike '*-research.md' -and $_.LastWriteTime -ge $began } |
        Sort-Object LastWriteTime | Select-Object -Last 1
    $text = if ($told) { Get-Content $told.FullName -Raw } else {
        "Reading what changed made no report$(if ($failed) { ': it failed' } else { ': this month was done already' })."
    }
    Set-Content (Join-Path $work 'run-report.md') $text

    $most = [int] $status.config.research
    # All the agent needs and hands in are files of its folder. It runs no
    # command: what it reads on the web may try to have one run.
    if (-not $NoResearch -and $most -gt 0) {
        & $exe guide | Set-Content (Join-Path $work 'guide.json')
        $broken = $LASTEXITCODE
        $queue = @(& $exe queue --take $most)
        $broken = $broken -or $LASTEXITCODE
        $queue | Set-Content (Join-Path $work 'queue.jsonl')
    }
    $agent = Get-Command claude -ErrorAction SilentlyContinue
    if ($NoResearch -or $most -le 0) {
        Say 'No research: it is turned off.'
    } elseif ($broken) {
        $failed = $true
        Say 'No research: the queue cannot be read.'
    } elseif (-not $queue) {
        Say 'No research: no series waits for it.'
    } elseif (-not $agent) {
        Say 'No research: the claude command is not installed. The queue is kept.'
    } else {
        # Without a budget nothing may be billed: with a key of the API every
        # word would be, so only a signed-in subscription is left to use.
        $given = @(
            '--print', '--permission-mode', 'dontAsk', '--strict-mcp-config',
            '--setting-sources', 'local', '--no-session-persistence',
            '--tools', 'Read,Write,WebSearch,WebFetch',
            '--allowedTools', 'Read(./**)', 'Edit(./**)', 'WebSearch', 'WebFetch'
        )
        $paid = [double] $status.config.paid
        if ($paid -le 0) {
            foreach ($name in 'ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'CLAUDE_CODE_USE_BEDROCK',
                'CLAUDE_CODE_USE_VERTEX', 'CLAUDE_CODE_USE_FOUNDRY') {
                Remove-Item "env:$name" -ErrorAction SilentlyContinue
            }
        }
        if ($Model) { $given += @('--model', $Model) }
        Say "Researching $($queue.Count) series"
        $prompt = Join-Path $here 'monthly.md'
        $records = Join-Path $work 'records'
        $until = (Get-Date).AddMinutes($AgentMinutes)
        # A second time for the records with something wrong, if there are any.
        foreach ($turn in 1, 2) {
            $said = Join-Path $folder "reports/$stamp-research$(if ($turn -gt 1) { '-corrections' }).md"
            # Both turns together stay within the budget.
            $all = $given
            if ($paid -gt 0) { $all += @('--max-budget-usd', "$($paid * (0.8, 0.2)[$turn - 1])") }
            $run = Start-Process -FilePath $agent.Source -ArgumentList ($all | ForEach-Object { "`"$_`"" }) `
                -WorkingDirectory $work -RedirectStandardInput $prompt -RedirectStandardOutput $said `
                -RedirectStandardError "$log.agent$turn" -WindowStyle Hidden -PassThru
            $null = $run.Handle
            $left = [Math]::Max(1, [int] ($until - (Get-Date)).TotalMilliseconds)
            if (-not $run.WaitForExit($left)) {
                $run.Kill($true)
                $failed = $true
                Say "The agent was stopped after $AgentMinutes minutes. What it wrote is kept."
                break
            }
            if ($run.ExitCode) {
                $failed = $true
                Say "The agent ended with code $($run.ExitCode); see $said and $log.agent$turn"
                break
            }
            Say "The agent's report: $said"
            $refused = @(& $exe ingest --dry-run $records | Where-Object { $_ -like 'refused: *' })
            if ($LASTEXITCODE) { $failed = $true; Say 'The records could not be checked.'; break }
            if (-not $refused) { break }
            $refused | Set-Content (Join-Path $work 'refused.txt')
        }
        & $exe ingest $records *>> $log
        if ($LASTEXITCODE) { $failed = $true; Say "The records could not be taken in; they are in $records" }
        $put = Join-Path $work 'deferred.json'
        if (Test-Path $put) {
            try {
                foreach ($one in (Get-Content $put -Raw | ConvertFrom-Json).PSObject.Properties) {
                    if ($one.Name -notmatch '^\d+$') { continue }
                    $why = "Put off: $($one.Value)" -replace '\s+', ' '
                    & $exe defer $one.Name $why.Substring(0, [Math]::Min(200, $why.Length)) *>> $log
                    if ($LASTEXITCODE) { $failed = $true; Say "Series $($one.Name) could not be put off." }
                }
            } catch { $failed = $true; Say "deferred.json cannot be read: $_" }
        }
    }
    Say 'Putting what came of it to use'
    & $exe build *>> $log
    if ($LASTEXITCODE) { $failed = $true; Say 'The new index was not put to use; the one before stays.' }
    & $exe check *>> $log
    if ($LASTEXITCODE) {
        $failed = $true
        Say 'The index in use does not hold up: going back to the one before.'
        & $exe rollback *>> $log
    }
} finally {
    & $exe end *>> $log
    Say "Done. Log: $log"
}
if ($failed) { exit 2 }
