$ErrorActionPreference = "Stop"

# 安装：复制到 %ProgramFiles%\SkynetFirewall，建开始菜单快捷方式。
# 需要管理员权限（复制到 Program Files）。
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$src = Join-Path $root "dist"
if (-not (Test-Path (Join-Path $src "Skynet-Firewall.exe"))) {
    $src = Join-Path $root "target\release"
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "需要管理员权限：右键 PowerShell -> 以管理员身份运行，再执行本脚本"
}

Get-Process Skynet-Firewall, fwhelper -ErrorAction SilentlyContinue | Stop-Process -Force

$dest = Join-Path $env:ProgramFiles "SkynetFirewall"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item (Join-Path $src "Skynet-Firewall.exe") $dest -Force
Copy-Item (Join-Path $src "fwhelper.exe") $dest -Force

$startMenu = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs"
$lnk = Join-Path $startMenu "天网哨兵.lnk"
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($lnk)
$shortcut.TargetPath = Join-Path $dest "Skynet-Firewall.exe"
$shortcut.WorkingDirectory = $dest
$shortcut.Description = "天网哨兵 · 联网进程观测与按应用拦截"
$shortcut.Save()

Write-Host "已安装到 $dest"
Write-Host "开始菜单：$lnk"
Write-Host "启动后会弹 UAC，同意即可。"
