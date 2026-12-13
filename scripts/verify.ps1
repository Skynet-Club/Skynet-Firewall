$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

$helper = Join-Path $root "target\release\fwservice.exe"
if (-not (Test-Path $helper)) {
    $helper = Join-Path $root "target\debug\fwservice.exe"
}
if (-not (Test-Path $helper)) {
    throw "先 cargo build（或 scripts\build.ps1）"
}

Write-Host "== 服务 =="
& $helper query

Write-Host "== 快照 =="
$json = & $helper --once
$snap = $json | ConvertFrom-Json
Write-Host ("权限：" + $(if ($snap.privileged) { "管理员" } else { "普通用户（速率/拦截不可用）" }))
Write-Host ("应用数：" + $snap.apps.Count)
$snap.apps |
    Sort-Object { $_.up_bps + $_.down_bps } -Descending |
    Select-Object -First 10 name, user, session, conns, up_bps, down_bps |
    Format-Table -AutoSize

Write-Host "== WFP =="
$procs = Get-Process fwservice -ErrorAction SilentlyContinue
if ($procs) {
    Write-Host ("fwservice 在运行（pid " + (($procs | ForEach-Object { $_.Id }) -join ", ") + "）：WFP 动态过滤器随它存在")
} else {
    Write-Host "fwservice 未运行：WFP 动态会话已关闭，过滤器应已由内核摘除"
}
Write-Host "（WFP 过滤器不出现在 netsh advfirewall 的规则列表里，这是预期行为）"

Write-Host "== 账本 =="
$ledger = Join-Path $env:ProgramData "SkynetFirewall\ledger"
if (Test-Path $ledger) {
    Get-ChildItem $ledger | Select-Object Name, Length, LastWriteTime
} else {
    Write-Host "还没有账本（采集器要跑满一分钟才落第一行）"
}
