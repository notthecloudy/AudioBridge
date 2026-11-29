[CmdletBinding()]
param(
    # Register the daemon in HKCU Run so it starts when the user signs in.
    [switch]$Autostart
)

$ErrorActionPreference = 'Stop'

$AppName = 'AudioBridge'
$InstallDir = Join-Path $env:LOCALAPPDATA $AppName
$SourceDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ExeSource = Join-Path $SourceDir 'audiobridge.exe'

if (-not (Test-Path $ExeSource)) {
    throw "audiobridge.exe was not found next to install.ps1. Extract the whole zip and run install.ps1 from that folder."
}

# Stop a running instance so Copy-Item can replace the executable.
Get-Process -Name 'audiobridge' -ErrorAction SilentlyContinue |
    Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item $ExeSource (Join-Path $InstallDir 'audiobridge.exe') -Force
foreach ($file in @('README.md', 'pair.cmd', 'uninstall.ps1')) {
    $source = Join-Path $SourceDir $file
    if (Test-Path $source) {
        Copy-Item $source (Join-Path $InstallDir $file) -Force
    }
}
Write-Host "Installed $AppName to $InstallDir"

# Per-user PATH. No administrator rights are needed for this or the install.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -eq $userPath) {
    $userPath = ''
}
$pathParts = @($userPath -split ';' | Where-Object { $_ -ne '' })
if ($pathParts -notcontains $InstallDir) {
    $trimmed = $userPath.TrimEnd(';')
    if ($trimmed -eq '') {
        $newPath = $InstallDir
    } else {
        $newPath = $trimmed + ';' + $InstallDir
    }
    # The user PATH is normally REG_EXPAND_SZ; writing it back as ExpandString
    # keeps entries such as %USERPROFILE% expandable.
    $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if ($null -eq $environmentKey) {
        $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    }
    try {
        $environmentKey.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    } finally {
        $environmentKey.Close()
    }
    Write-Host "Added $InstallDir to the user PATH. Open a new terminal to use 'audiobridge'."
}
# Make the command usable in the current session too.
if ([string]::IsNullOrEmpty($env:Path)) {
    $env:Path = $InstallDir
} else {
    $processParts = @($env:Path -split ';' | Where-Object { $_ -ne '' })
    if ($processParts -notcontains $InstallDir) {
        $env:Path = $env:Path.TrimEnd(';') + ';' + $InstallDir
    }
}

# Start Menu shortcut. The tray app is deferred, so this opens a console window.
$startMenu = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
New-Item -ItemType Directory -Force -Path $startMenu | Out-Null
$shortcutPath = Join-Path $startMenu "$AppName.lnk"
$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = Join-Path $InstallDir 'audiobridge.exe'
$shortcut.Arguments = '--static-token --mode balanced'
$shortcut.WorkingDirectory = $InstallDir
$shortcut.Description = 'AudioBridge LAN audio receiver'
$shortcut.Save()
Write-Host "Created Start Menu shortcut: $shortcutPath"

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if ($Autostart) {
    New-Item -Path $runKey -Force | Out-Null
    $command = '"' + (Join-Path $InstallDir 'audiobridge.exe') + '" --static-token --mode balanced'
    Set-ItemProperty -Path $runKey -Name $AppName -Value $command
    Write-Host 'Enabled autostart for the current user (HKCU Run).'
} else {
    Write-Host 'Autostart is off. Re-run install.ps1 -Autostart to enable it.'
}

# Windows Firewall is per-machine and normally needs elevation. The rules
# allow the installed program on every profile, so they keep working if the
# daemon's ports change. Try the cmdlets, and print copy-pasteable commands if
# the user is not elevated.
$exePath = Join-Path $InstallDir 'audiobridge.exe'
$firewallRules = @(
    @{ Name = 'AudioBridge TCP 8765' },
    @{ Name = 'AudioBridge UDP 47832' }
)
foreach ($rule in $firewallRules) {
    $manual = "New-NetFirewallRule -DisplayName '$($rule.Name)' -Direction Inbound -Action Allow -Program '$exePath' -Profile Domain,Private,Public"
    try {
        $existing = Get-NetFirewallRule -DisplayName $rule.Name -ErrorAction SilentlyContinue
        if ($null -eq $existing) {
            New-NetFirewallRule -DisplayName $rule.Name -Direction Inbound -Action Allow -Program $exePath -Profile Domain,Private,Public | Out-Null
            Write-Host "Added firewall rule: $($rule.Name)"
        } else {
            Write-Host "Firewall rule already present: $($rule.Name)"
        }
    } catch {
        Write-Warning "Could not add firewall rule '$($rule.Name)': $($_.Exception.Message)"
        Write-Host 'Run this in an elevated PowerShell to add it manually:'
        Write-Host "  $manual"
    }
}

Write-Host ''
Write-Host 'Next steps:'
Write-Host '  1. Start AudioBridge from the Start Menu shortcut, or run:'
Write-Host "       `"$InstallDir\audiobridge.exe`" --static-token --mode balanced"
Write-Host '  2. Open a second terminal and run:'
Write-Host '       audiobridge pair'
Write-Host '     (or run pair.cmd from the install folder)'
Write-Host '  3. Open the printed phone URL on the same LAN.'
Write-Host ''
Write-Host 'No Windows service is installed. The tray app is deferred; close the console window to stop the daemon.'
