# AirMic Installer (Windows)
$ErrorActionPreference = "Stop"

$InstallDir = "$env:LOCALAPPDATA\AirMic"
$RepoApi = "https://api.github.com/repos/iamtawha/tmic/releases/latest"
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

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
