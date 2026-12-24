# Windows process samples for the isolated request_selection fixture.
# Run the exact test executable from Cargo's --no-run output, not cargo itself.
param(
    [Parameter(Mandatory)][string]$TestBinary,
    [ValidateSet('api', 'signed', 'signed-batch', 'plain', 'large', 'large-batch', 'large-queue')]
    [string]$Scenario = 'api'
)

$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $TestBinary
if ($exe.Name -notmatch '^request_selection(-[0-9a-f]+)?\.exe$') {
    throw 'Expected the request_selection test executable'
}
$info = [Diagnostics.ProcessStartInfo]::new($exe.FullName)
$info.WorkingDirectory = (Resolve-Path -LiteralPath "$PSScriptRoot/../../hosted/server").Path
$case = switch ($Scenario) {
    'api'          { 'statement_metrics::mixed::routes::isolated_api_worker' }
    'signed'       { 'server_dispatch_cases::server_account::routes::signed_routes' }
    'signed-batch' { 'server_dispatch_cases::server_account::routes::isolated_short_batch' }
    'plain'        { 'server_dispatch_cases::server_account::routes::isolated_plain' }
    'large'        { 'server_dispatch_cases::server_account::routes::isolated_large' }
    'large-batch'  { 'server_dispatch_cases::server_account::routes::isolated_large_batch' }
    'large-queue'  { 'server_dispatch_cases::server_account::routes::isolated_large_queue' }
}
$info.Arguments = "--ignored --test-threads=1 --nocapture --exact $case"
$info.UseShellExecute = $false
$info.Environment['RELAY_TEST_WORKER_SAMPLER'] = '1'
$info.RedirectStandardInput = $true
$info.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
$info.RedirectStandardOutput = $true
$info.CreateNoWindow = $true

function Read-Sample([int]$WorkerId) {
    $worker = [Diagnostics.Process]::GetProcessById($WorkerId)
    try {
        $cpu = $worker.TotalProcessorTime.Ticks
        $rss = $worker.WorkingSet64
        $privateBytes = $worker.PrivateMemorySize64
        $peak = $worker.PeakWorkingSet64
        $at = ([DateTime]::UtcNow.Ticks - [DateTime]::UnixEpoch.Ticks) / 10
        if ($worker.HasExited) { throw 'Worker already exited' }
        return @{
            name = $worker.ProcessName; at = $at; cpu = $cpu
            rss = $rss; privateBytes = $privateBytes; peak = $peak
        }
    } finally {
        $worker.Dispose()
    }
}

# Prime the observer before receiving the first marker. Never sample the
# harness or the database as a substitute for a missing worker.
$null = Read-Sample $PID
$samples = @()
$pattern = 'isolated_worker sync=true pid=(\d+) streaming=(true|false) phase=(run|idle) completed=(\d+) unix_us=(\d+)'
$run = [Diagnostics.Process]::Start($info)
try {
    while ($null -ne ($line = $run.StandardOutput.ReadLine())) {
        if ($line -match $pattern) {
            try {
                $sample = Read-Sample $Matches[1]
                $samples += $sample + @{
                    worker = $Matches[1]; streaming = $Matches[2]; phase = $Matches[3]
                    completed = [int]$Matches[4]; marker = [long]$Matches[5]
                }
            } catch {
                # Keep draining the test so its child and cluster can shut down.
                Write-Warning $_.Exception.Message
            } finally {
                $run.StandardInput.WriteLine('sampled')
            }
        } else {
            Write-Output $line
        }
    }
    $run.WaitForExit()
    if ($run.ExitCode -ne 0) { exit $run.ExitCode }
} finally {
    $run.Dispose()
}

if ($samples.Count -ne 8) { throw "Expected eight process samples, received $($samples.Count)" }
foreach ($streaming in 'false', 'true') {
    $series = @($samples | Where-Object { $_.streaming -eq $streaming })
    if (($series.completed -join ',') -ne '0,1,33,33' -or
        ($series.phase -join ',') -ne 'run,run,run,idle' -or
        ($series.worker | Select-Object -Unique).Count -ne 1) {
        throw 'Missing or inconsistent worker boundaries'
    }
    $previous = $null
    foreach ($s in $series) {
        $lag = [math]::Round($s.at - $s.marker)
        if ($s.name -ne 'zenith-relay-hosted' -or $lag -lt 0 -or $lag -gt 10000) {
            throw "Invalid process or delayed sample (lag_us=$lag)"
        }
        $elapsed = if ($previous) { [math]::Round($s.at - $previous.at) } else { 'startup' }
        $cpu = if ($previous) { $s.cpu - $previous.cpu } else { $s.cpu }
        Write-Output ("worker scenario=$Scenario streaming=$streaming phase=$($s.phase) completed=$($s.completed) " +
            "lag_us=$lag elapsed_us=$elapsed cpu_ms=$($cpu / 10000) rss_bytes=$($s.rss) " +
            "private_bytes=$($s.privateBytes) peak_rss_bytes=$($s.peak)")
        $previous = $s
    }
}
