$ErrorActionPreference = "Stop"

$RootDir = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $RootDir

Write-Host "[1/3] Building release binaries..."
cargo build --release --workspace

$DaemonExe = Join-Path $RootDir "target\release\router-daemon.exe"
$GuiExe = Join-Path $RootDir "target\release\router-gui.exe"
$WintunDll = Join-Path (Split-Path $DaemonExe) "wintun.dll"

if (-not (Test-Path $WintunDll)) {
    Write-Warning "wintun.dll not found next to $DaemonExe."
    Write-Warning "Download official signed wintun.dll (amd64) from https://www.wintun.net/ and place it at: $WintunDll"
}

Write-Host "[2/3] Launching elevated router-daemon.exe..."
Start-Process -FilePath $DaemonExe -ArgumentList "--auto-start-tun" -Verb RunAs

Start-Sleep -Seconds 2
Write-Host "[3/3] Launching router-gui.exe as current user..."
Start-Process -FilePath $GuiExe
