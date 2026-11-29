[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

$AppName = 'AudioBridge'
$InstallDir = Join-Path $env:LOCALAPPDATA $AppName
$ExePath = Join-Path $InstallDir 'audiobridge.exe'

# Stop a running instance so the executable can be removed. This is a
# per-user uninstall; it does not touch other users or machine-wide settings.
Get-Process -Name 'audiobridge' -ErrorAction SilentlyContinue |
    Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
Remove-ItemProperty -Path $runKey -Name $AppName -ErrorAction SilentlyContinue

$shortcutPath = Join-Path (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs') "$AppName.lnk"
Remove-Item $shortcutPath -Force -ErrorAction SilentlyContinue

$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($null -ne $userPath) {
    $pathParts = @($userPath -split ';' | Where-Object { $_ -ne '' })
    if ($pathParts -contains $InstallDir) {
        $newPath = @($pathParts | Where-Object { $_ -ne $InstallDir }) -join ';'
        # Keep the user PATH as REG_EXPAND_SZ so entries such as %USERPROFILE%
        # keep expanding.
        $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        if ($null -eq $environmentKey) {
            $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        }
        try {
            $environmentKey.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
        } finally {
            $environmentKey.Close()
        }
        Write-Host "Removed $InstallDir from the user PATH."
    }
}

for ($attempt = 1; $attempt -le 3; $attempt++) {
    Remove-Item $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    if (-not (Test-Path $InstallDir)) {
        break
    }
    Start-Sleep -Milliseconds 500
}
if (Test-Path $InstallDir) {
    throw "Could not remove $InstallDir. Stop any running audiobridge process and delete the folder manually."
}

$firewallRules = @(
    @{ Name = 'AudioBridge TCP 8765' },
    @{ Name = 'AudioBridge UDP 47832' }
)
foreach ($rule in $firewallRules) {
    $manual = "Remove-NetFirewallRule -DisplayName '$($rule.Name)'"
    try {
        $existing = Get-NetFirewallRule -DisplayName $rule.Name -ErrorAction SilentlyContinue
        if ($null -ne $existing) {
            Remove-NetFirewallRule -DisplayName $rule.Name
            Write-Host "Removed firewall rule: $($rule.Name)"
        }
    } catch {
        Write-Warning "Could not remove firewall rule '$($rule.Name)': $($_.Exception.Message)"
        Write-Host 'Run this in an elevated PowerShell to remove it manually:'
        Write-Host "  $manual"
    }
}

Write-Host ''
Write-Host "Removed $AppName from $InstallDir."
Write-Host 'The token and config under %USERPROFILE%\.config\audiobridge were left in place.'
Write-Host 'Delete that folder manually if you also want to discard the pairing token.'
