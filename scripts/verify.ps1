$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

$helper = Join-Path $root "target\release\fwhelper.exe"
if (-not (Test-Path $helper)) {
    $helper = Join-Path $root "target\debug\fwhelper.exe"
}
if (-not (Test-Path $helper)) {
    throw "先 cargo build（或 scripts\build.ps1）"
}

Write-Host "== 快照 =="
$json = & $helper --once
$snap = $json | ConvertFrom-Json
Write-Host ("权限：" + $(if ($snap.privileged) { "管理员" } else { "普通用户（速率/拦截不可用）" }))
Write-Host ("应用数：" + $snap.apps.Count)
$snap.apps |
    Sort-Object { $_.up_bps + $_.down_bps } -Descending |
    Select-Object -First 10 name, user, session, conns, up_bps, down_bps |
    Format-Table -AutoSize

Write-Host "== 本程序添加的防火墙规则 =="
$rules = netsh advfirewall firewall show rule name=all | Out-String
($rules -split "`r?`n") | Where-Object { $_ -match "SkynetFirewall-" } | ForEach-Object { $_.Trim() }

Write-Host "== 账本 =="
$ledger = Join-Path $env:ProgramData "SkynetFirewall\ledger"
if (Test-Path $ledger) {
    Get-ChildItem $ledger | Select-Object Name, Length, LastWriteTime
} else {
    Write-Host "还没有账本（采集器要跑满一分钟才落第一行）"
}
