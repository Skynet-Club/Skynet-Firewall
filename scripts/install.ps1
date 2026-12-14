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

$dest = Join-Path $env:ProgramFiles "SkynetFirewall"
New-Item -ItemType Directory -Force -Path $dest | Out-Null

# 旧版本/旧服务先停掉，否则 exe 被占用无法覆盖
Get-Process Skynet-Firewall, fwservice, fwhelper -ErrorAction SilentlyContinue | Stop-Process -Force

$oldService = Join-Path $dest "fwservice.exe"
if (Test-Path $oldService) {
    & $oldService uninstall 2>$null | Out-Null
}
# 兜底：服务可能是从别的路径注册的
$svc = Get-Service -Name "skynet-firewall" -ErrorAction SilentlyContinue
if ($svc) {
    Stop-Service -Name "skynet-firewall" -Force -ErrorAction SilentlyContinue
    sc.exe delete skynet-firewall | Out-Null
    Start-Sleep -Milliseconds 800
}

Copy-Item (Join-Path $src "Skynet-Firewall.exe") $dest -Force
Copy-Item (Join-Path $src "fwservice.exe") $dest -Force

# 注册并启动 LocalSystem 服务
& (Join-Path $dest "fwservice.exe") install
if ($LASTEXITCODE -ne 0) { throw "服务安装失败" }

$startMenu = Join-Path $env:ProgramData "Microsoft\Windows\Start Menu\Programs"
$lnk = Join-Path $startMenu "天网哨兵.lnk"
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($lnk)
$shortcut.TargetPath = Join-Path $dest "Skynet-Firewall.exe"
$shortcut.WorkingDirectory = $dest
$shortcut.Description = "天网哨兵 · 联网进程观测与按应用拦截"
$shortcut.IconLocation = "$dest\Skynet-Firewall.exe,0"
$shortcut.Save()

Write-Host "已安装到 $dest"
Write-Host "开始菜单：$lnk"
Write-Host "服务已安装并启动；GUI 以普通用户运行，不再弹 UAC。"
