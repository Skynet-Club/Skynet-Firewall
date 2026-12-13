param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root

if (-not $SkipTests) {
    cargo test
    if ($LASTEXITCODE -ne 0) { throw "cargo test 失败" }
}

cargo clippy --all-targets -- -D warnings
if ($LASTEXITCODE -ne 0) { throw "cargo clippy 失败" }

cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build 失败" }

$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item (Join-Path $root "target\release\Skynet-Firewall.exe") $dist -Force
Copy-Item (Join-Path $root "target\release\fwservice.exe") $dist -Force

Write-Host "构建完成：$dist"
Get-ChildItem $dist | Select-Object Name, Length
