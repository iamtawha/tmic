# AirMic Installer (Windows)
$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$InstallDir = "$env:LOCALAPPDATA\AirMic"
$RepoApi = "https://api.github.com/repos/iamtawha/tmic/releases/latest"
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

# Stop any running instance before replacing the binary
Stop-Process -Name "airmic-desktop" -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

Write-Host "[AirMic] Checking VB-Audio Virtual Cable..." -ForegroundColor Cyan
$HasVbCable = Get-CimInstance Win32_SoundDevice | Where-Object { $_.Name -like "*VB-Audio Virtual Cable*" }
if (-not $HasVbCable) {
    Write-Host "[AirMic] Installing VB-Audio Virtual Cable driver..." -ForegroundColor Yellow
    $VbZip = "$env:TEMP\vbcable.zip"
    $VbDir = "$env:TEMP\vbcable_setup"
    Invoke-WebRequest -Uri "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip" -OutFile $VbZip
    Expand-Archive -Path $VbZip -DestinationPath $VbDir -Force
    $SetupExe = Join-Path $VbDir "VBCABLE_Setup_x64.exe"
    if (Test-Path $SetupExe) {
        Start-Process -FilePath $SetupExe -ArgumentList "-i","-h" -Verb RunAs -Wait
    }
    Remove-Item $VbZip,$VbDir -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "[AirMic] Checking latest GitHub release..." -ForegroundColor Cyan
$ExeDest = "$InstallDir\airmic-desktop.exe"
$Downloaded = $false

try {
    $rel = Invoke-RestMethod -Uri $RepoApi -Headers @{ "User-Agent" = "AirMic-Installer" } -TimeoutSec 10
    $asset = $rel.assets | Where-Object { $_.name -like "*.exe" } | Select-Object -First 1
    if ($asset) {
        Write-Host "[AirMic] Downloading $($rel.tag_name)..." -ForegroundColor Green
        Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $ExeDest
        $Downloaded = $true
    }
} catch {
    Write-Host "[AirMic] No prebuilt release binary found; building from source..." -ForegroundColor Yellow
}

if (-not $Downloaded) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "Failed to download prebuilt release from GitHub, and Rust/Cargo is not installed to build from source."
    }
    $SrcDir = "$InstallDir\src"
    if (Test-Path "$SrcDir\.git") {
        git -C $SrcDir pull --ff-only
    } else {
        git clone --depth 1 https://github.com/iamtawha/tmic.git $SrcDir
    }
    Push-Location "$SrcDir\desktop-rust"
    $env:CMAKE_POLICY_VERSION_MINIMUM = "3.5"
    cargo build --release
    Copy-Item "target\release\airmic-desktop.exe" $ExeDest -Force
    Pop-Location
}

# Create Desktop shortcut
$DesktopPath = [Environment]::GetFolderPath("Desktop")
$WshShell = New-Object -ComObject WScript.Shell
$Shortcut = $WshShell.CreateShortcut("$DesktopPath\AirMic.lnk")
$Shortcut.TargetPath = $ExeDest
$Shortcut.WorkingDirectory = $InstallDir
$Shortcut.Save()

Write-Host "[AirMic] Installed to $ExeDest (Desktop shortcut created)." -ForegroundColor Green
Start-Process -FilePath $ExeDest
