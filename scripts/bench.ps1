[CmdletBinding()]
param(
    [ValidateRange(1, 3600)][int]$Seconds = 30,
    [Parameter(Mandatory)][ValidateSet('no-client', 'window-idle', 'tray', 'mini', 'active', 'demo')]
    [string]$Scenario,
    [ValidateRange(1, 2147483647)][int]$GuiPid,
    [switch]$AsJson
)

$ErrorActionPreference = 'Stop'

function Get-ServicePid {
    $svc = Get-CimInstance -ClassName Win32_Service -Filter "Name='skynet-firewall'"
    if (-not $svc -or $svc.State -ne 'Running' -or -not $svc.ProcessId) {
        throw 'The installed skynet-firewall service is not running.'
    }
    [int]$svc.ProcessId
}

function Get-Sample([int]$ProcessId) {
    $p = Get-Process -Id $ProcessId
    if ($p.ProcessName -ine 'Skynet-Firewall') {
        throw "PID $ProcessId is not Skynet-Firewall.exe."
    }
    # Raw PerfProc counters are readable even when the service is LocalSystem.
    $raw = Get-CimInstance Win32_PerfRawData_PerfProc_Process -Filter "IDProcess=$ProcessId"
    if (-not $raw -or -not $raw.Timestamp_Sys100NS) {
        throw "No process performance counters for PID $ProcessId."
    }
    $raw
}

$targets = [ordered]@{}
if ($Scenario -ne 'demo') { $targets['service'] = Get-ServicePid }
if ($Scenario -eq 'no-client') {
    if ($GuiPid) { throw '-GuiPid is not valid for no-client.' }
    $other = @(Get-Process -Name 'Skynet-Firewall' -ErrorAction SilentlyContinue |
        Where-Object Id -ne $targets['service'])
    if ($other.Count -gt 0) { throw 'Close other Skynet-Firewall processes before measuring no-client.' }
} else {
    if (-not $GuiPid) { throw 'Pass the PID of the already-running GUI with -GuiPid.' }
    if ($GuiPid -eq $targets['service']) { throw '-GuiPid identifies the service, not the GUI.' }
    $targets['gui'] = $GuiPid
}

$before = @{}
foreach ($role in $targets.Keys) { $before[$role] = Get-Sample $targets[$role] }
Start-Sleep -Seconds $Seconds
$results = foreach ($role in $targets.Keys) {
    $end = Get-Sample $targets[$role]
    $start = $before[$role]
    if ($end.ElapsedTime -ne $start.ElapsedTime -or
        $end.PercentProcessorTime -lt $start.PercentProcessorTime) {
        throw "The process for $role changed during the sample."
    }
    $elapsed = ([decimal]$end.Timestamp_Sys100NS - [decimal]$start.Timestamp_Sys100NS) / 10000000
    if ($elapsed -le 0) { throw 'The performance counter clock did not advance.' }
    $cpu = ([decimal]$end.PercentProcessorTime - [decimal]$start.PercentProcessorTime) / 10000
    [pscustomobject]@{
        Scenario = $Scenario
        Role = $role
        PID = $end.IDProcess
        Seconds = [math]::Round($elapsed, 3)
        CpuMs = [math]::Round($cpu, 2)
        SingleCorePercent = [math]::Round($cpu / ($elapsed * 10), 3)
        WorkingSetMiB = [math]::Round($end.WorkingSet / 1MB, 2)
        PrivateMiB = [math]::Round($end.PrivateBytes / 1MB, 2)
    }
}
if ($targets.Contains('service') -and (Get-ServicePid) -ne $targets['service']) {
    throw 'The SCM service PID changed during the sample.'
}
if ($AsJson) { ConvertTo-Json -InputObject @($results) -Compress } else { $results }
