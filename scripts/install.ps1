# AudioBridge installer (per-user, no admin required except the firewall UAC prompt).
# Usage: powershell -ExecutionPolicy Bypass -File install.ps1 [-ExePath <path>] [-InstallDir <dir>]
# Defaults: ExePath = ..\target\release\audiobridge-server.exe, InstallDir = %LOCALAPPDATA%\AudioBridge

param(
    [string]$ExePath = (Join-Path $PSScriptRoot "..\target\release\audiobridge-server.exe"),
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "AudioBridge")
)

$ErrorActionPreference = "Stop"
$exe = (Resolve-Path -LiteralPath $ExePath -ErrorAction Stop).Path
$installedExe = Join-Path $InstallDir "audiobridge-server.exe"

Write-Host "Installing AudioBridge to $InstallDir"

# 1. Copy the executable.
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
Copy-Item -LiteralPath $exe -Destination $installedExe -Force

# 2. Add the firewall rule (the exe self-elevates; one UAC prompt).
Write-Host "Adding firewall rule (UAC prompt may appear)..."
& $installedExe --install-firewall
if ($LASTEXITCODE -ne 0) {
    Write-Warning "Firewall rule install failed. Run '$installedExe --install-firewall' manually."
}

# 3. Start Menu shortcut.
$shortcutDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$shortcut = Join-Path $shortcutDir "AudioBridge.lnk"
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($shortcut)
$lnk.TargetPath = $installedExe
$lnk.Arguments = "--ui"
$lnk.WorkingDirectory = $InstallDir
$lnk.Description = "AudioBridge - stream PC audio to your phone"
$lnk.Save()

# 4. Uninstaller script (self-contained; removes rule, shortcut, registry entry, files).
$uninstaller = Join-Path $InstallDir "uninstall.ps1"
@'
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA "AudioBridge")
)

$ErrorActionPreference = "Stop"
$installedExe = Join-Path $InstallDir "audiobridge-server.exe"

Write-Host "Removing AudioBridge firewall rule (UAC prompt may appear)..."
if (Test-Path -LiteralPath $installedExe) {
    & $installedExe --remove-firewall
}

$shortcut = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\AudioBridge.lnk"
if (Test-Path -LiteralPath $shortcut) { Remove-Item -LiteralPath $shortcut -Force }

$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\AudioBridge"
if (Test-Path $uninstallKey) { Remove-Item -Path $uninstallKey -Recurse -Force }

if (Test-Path -LiteralPath $InstallDir) { Remove-Item -LiteralPath $InstallDir -Recurse -Force }

Write-Host "AudioBridge uninstalled."
'@ | Set-Content -LiteralPath $uninstaller -Encoding UTF8

# 5. Registry uninstall entry (per-user).
$uninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\AudioBridge"
New-Item -Path $uninstallKey -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "DisplayName" -Value "AudioBridge" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "DisplayVersion" -Value "0.1.0" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "Publisher" -Value "AudioBridge" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "InstallLocation" -Value $InstallDir -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "DisplayIcon" -Value $installedExe -PropertyType String -Force | Out-Null
New-ItemProperty -Path $uninstallKey -Name "UninstallString" -Value "powershell -NoProfile -ExecutionPolicy Bypass -File `"$uninstaller`"" -PropertyType String -Force | Out-Null

Write-Host "Done. AudioBridge installed at $installedExe"
Write-Host "Uninstall: $uninstaller"
exit 0