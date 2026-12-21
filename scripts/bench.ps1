param(
    [int]$Seconds = 10
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

$svc = Join-Path $root "target\release\Skynet-Firewall.exe"
$gui = Join-Path $root "target\release\Skynet-Firewall.exe"
if (-not (Test-Path $svc) -or -not (Test-Path $gui)) {
    throw "先 cargo build --release"
}

$svcProc = Start-Process -FilePath $svc -ArgumentList "console" -PassThru `
    -RedirectStandardError "$env:TEMP\fw-bench-svc.txt" `
    -RedirectStandardOutput "$env:TEMP\fw-bench-svc-out.txt"
Start-Sleep -Seconds 1

$env:FWMON_QA_QUIT = "$($Seconds + 10)"
$guiProc = Start-Process -FilePath $gui -PassThru

Start-Sleep -Seconds 3
$s0 = Get-Process -Id $svcProc.Id
$g0 = Get-Process -Id $guiProc.Id
$sc0 = $s0.TotalProcessorTime.TotalMilliseconds
$gc0 = $g0.TotalProcessorTime.TotalMilliseconds

Start-Sleep -Seconds $Seconds

$s1 = Get-Process -Id $svcProc.Id
$g1 = Get-Process -Id $guiProc.Id
$sc = $s1.TotalProcessorTime.TotalMilliseconds - $sc0
$gc = $g1.TotalProcessorTime.TotalMilliseconds - $gc0

Write-Host ("窗口：{0} 秒" -f $Seconds)
Write-Host ("服务  CPU {0:N0} ms  WS {1:N1} MB  Private {2:N1} MB" -f `
    $sc, ($s1.WorkingSet64 / 1MB), ($s1.PrivateMemorySize64 / 1MB))
Write-Host ("GUI   CPU {0:N0} ms  WS {1:N1} MB  Private {2:N1} MB" -f `
    $gc, ($g1.WorkingSet64 / 1MB), ($g1.PrivateMemorySize64 / 1MB))

$guiProc | Wait-Process -Timeout ($Seconds + 20) -ErrorAction SilentlyContinue
Stop-Process -Id $svcProc.Id -Force -ErrorAction SilentlyContinue
