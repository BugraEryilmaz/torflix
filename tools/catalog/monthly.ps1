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
    [switch] $NoResearch
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$here = $PSScriptRoot
$exe = Join-Path $here 'torflix-catalog.exe'
if (-not (Test-Path $exe)) { $exe = 'torflix-catalog' }
if ($Catalog) { $env:TORFLIX_CATALOG = $Catalog }
$env:PATH = "$here;$env:PATH"

$status = & $exe status | Out-String
if ($LASTEXITCODE) { throw "torflix-catalog status failed" }
$status = $status | ConvertFrom-Json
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
    $given = @('run', '--scheduled')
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
    $agent = Get-Command claude -ErrorAction SilentlyContinue
    if ($NoResearch -or $most -le 0) {
        Say 'No research: it is turned off.'
    } elseif (-not $agent) {
        Say 'No research: the claude command is not installed. The queue is kept.'
    } else {
        # Without a budget nothing may be billed: with a key of the API every
        # word would be, so only a signed-in subscription is left to use.
        $given = @(
            '--print', '--permission-mode', 'dontAsk', '--strict-mcp-config',
            '--setting-sources', 'local', '--no-session-persistence',
            '--tools', 'Bash,Read,Write,WebSearch,WebFetch',
            '--allowedTools', 'Bash(torflix-catalog *)', 'Read(./**)',
            'Edit(./**)', 'WebSearch', 'WebFetch'
        )
        $paid = [double] $status.config.paid
        if ($paid -gt 0) {
            $given += @('--max-budget-usd', "$paid")
        } else {
            foreach ($name in 'ANTHROPIC_API_KEY', 'ANTHROPIC_AUTH_TOKEN', 'CLAUDE_CODE_USE_BEDROCK',
                'CLAUDE_CODE_USE_VERTEX', 'CLAUDE_CODE_USE_FOUNDRY') {
                Remove-Item "env:$name" -ErrorAction SilentlyContinue
            }
        }
        if ($Model) { $given += @('--model', $Model) }
        Say "Researching up to $most series"
        $prompt = Join-Path $here 'monthly.md'
        $said = Join-Path $folder "reports/$stamp-research.md"
        $run = Start-Process -FilePath $agent.Source -ArgumentList ($given | ForEach-Object { "`"$_`"" }) `
            -WorkingDirectory $work -RedirectStandardInput $prompt -RedirectStandardOutput $said `
            -RedirectStandardError "$log.agent" -WindowStyle Hidden -PassThru
        $null = $run.Handle
        if (-not $run.WaitForExit($AgentMinutes * 60000)) {
            $run.Kill($true)
            $failed = $true
            Say "The agent was stopped after $AgentMinutes minutes. What it handed in is kept."
        } elseif ($run.ExitCode) {
            $failed = $true
            Say "The agent ended with code $($run.ExitCode); see $said and $log.agent"
        } else {
            Say "The agent's report: $said"
        }
        # What it wrote and did not hand in.
        & $exe ingest (Join-Path $work 'records') *>> $log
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
