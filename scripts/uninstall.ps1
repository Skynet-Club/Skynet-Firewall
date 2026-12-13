param(
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "需要管理员权限：右键 PowerShell -> 以管理员身份运行，再执行本脚本"
}

Get-Process Skynet-Firewall, fwservice, fwhelper -ErrorAction SilentlyContinue | Stop-Process -Force

$dest = Join-Path $env:ProgramFiles "SkynetFirewall"
$service = Join-Path $dest "fwservice.exe"
if (Test-Path $service) {
    & $service uninstall
} else {
    # 服务可能从别的路径注册
    $svc = Get-Service -Name "skynet-firewall" -ErrorAction SilentlyContinue
    if ($svc) {
        Stop-Service -Name "skynet-firewall" -Force -ErrorAction SilentlyContinue
        sc.exe delete skynet-firewall | Out-Null
    }
}

$lnk = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs\天网哨兵.lnk"
if (Test-Path $lnk) { Remove-Item $lnk -Force }

if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }

if ($PurgeData) {
    $data = Join-Path $env:ProgramData "SkynetFirewall"
    if (Test-Path $data) { Remove-Item $data -Recurse -Force }
    Write-Host "已删除配置、规则与账本：$data"
} else {
    Write-Host "用户规则与账本保留在 $(Join-Path $env:ProgramData 'SkynetFirewall')；加 -PurgeData 可一并删除"
}

Write-Host "已卸载。"
