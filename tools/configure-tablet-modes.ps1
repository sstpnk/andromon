[CmdletBinding()]
param(
    [string]$SettingsPath,
    [string]$TemplatePath = (Join-Path $PSScriptRoot 'driver\vdd_settings.xml'),
    [switch]$Restart,
    [switch]$OnlyIfNeeded,
    [string]$ResultPath = (Join-Path $env:TEMP 'andromon-tablet-modes-result.json')
)
$ErrorActionPreference = 'Stop'
$result = @{ Succeeded = $false; RebootRequired = $false }
$configurationWritten = $false
$registryChanged = $false
$restartAttempted = $false
try {
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator rights are required for VDD settings.' }
    $settingsKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
    $properties = Get-ItemProperty -LiteralPath $settingsKey -ErrorAction SilentlyContinue
    $property = if ($properties) { $properties.PSObject.Properties['VDDPATH'] }
    $oldDirectory = if ($property) { [string]$property.Value }
    if (-not $SettingsPath) {
        $directory = if ($oldDirectory) { $oldDirectory } elseif (Test-Path -LiteralPath 'C:\VirtualDisplayDriver\vdd_settings.xml') { 'C:\VirtualDisplayDriver' } else { Join-Path $env:ProgramData 'Andromon\VDD' }
        $SettingsPath = Join-Path $directory 'vdd_settings.xml'
    }
    $SettingsPath = [IO.Path]::GetFullPath($SettingsPath)
    $directory = Split-Path -Parent $SettingsPath
    New-Item -ItemType Directory -Path $directory -Force | Out-Null
    $existed = Test-Path -LiteralPath $SettingsPath
    $source = if ($existed) { $SettingsPath } else { $TemplatePath }
    $document = [Xml.XmlDocument]::new()
    $document.PreserveWhitespace = $true
    $document.Load($source)
    $resolutions = $document.SelectSingleNode('/vdd_settings/resolutions')
    if ($null -eq $resolutions) { throw 'Unsupported VDD settings format.' }
    $countNode = $document.SelectSingleNode('/vdd_settings/monitors/count')
    if ($null -eq $countNode -or $countNode.InnerText -notmatch '^\d+$') { throw 'Unsupported VDD monitor count.' }
    $countChanged = [int]$countNode.InnerText -ne 1
    if ($countChanged) { $countNode.InnerText = '1' }
    $result.DisplayCount = [int]$countNode.InnerText
    $added = @()
    foreach ($mode in @(@(800,600),@(1024,600),@(1024,768),@(1280,720),@(1280,800),@(1366,768),@(1440,900),@(1600,900),@(1920,1080),@(1920,1200))) {
        $width = $mode[0]; $height = $mode[1]
        if ($document.SelectSingleNode("/vdd_settings/resolutions/resolution[width='$width' and height='$height']")) { continue }
        $node = $document.CreateElement('resolution')
        foreach ($entry in @(@('width',$width),@('height',$height),@('refresh_rate',60))) {
            $child = $document.CreateElement($entry[0]); $child.InnerText = [string]$entry[1]; [void]$node.AppendChild($child)
        }
        [void]$resolutions.AppendChild($node)
        $added += "${width}x$height"
    }
    if ($OnlyIfNeeded -and -not $countChanged -and $added.Count -eq 0 -and $oldDirectory -eq $directory) {
        $result.Succeeded = $true
        $result.SettingsPath = $SettingsPath
        $result.Added = @()
        $result.Unchanged = $true
        return
    }
    if ($Restart) {
        if (Get-CimInstance Win32_Process -Filter "Name='andromon-host.exe'" | Where-Object CommandLine -Match '\-\-session-worker') { throw 'Close active Andromon sessions before updating VDD settings.' }
        & (Join-Path $PSScriptRoot 'display-layout.ps1')
        if ([AndromonVddModeGuard]::HasActiveVdd()) { throw 'An existing VDD screen is active; refusing to restart the shared adapter.' }
        $devices = @(Get-PnpDevice -Class Display -PresentOnly | Where-Object {
            $hardware = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds'
            $hardware.Data -contains 'Root\MttVDD'
        })
        if ($devices.Count -ne 1 -or $devices[0].Status -ne 'OK') { throw 'Expected exactly one healthy MttVDD adapter.' }
        [AndromonVddModeGuard]::CaptureLayout()
    }
    $temporary = $SettingsPath + '.andromon-' + [Guid]::NewGuid().ToString('N')
    $document.Save($temporary)
    $backup = $SettingsPath + '.andromon-backup-' + (Get-Date -Format 'yyyyMMdd-HHmmss')
    if ($existed) { [IO.File]::Replace($temporary,$SettingsPath,$backup) } else { [IO.File]::Move($temporary,$SettingsPath) }
    $configurationWritten = $true
    New-Item -Path $settingsKey -Force | Out-Null
    Set-ItemProperty -LiteralPath $settingsKey -Name VDDPATH -Value $directory
    $registryChanged = $true
    if ($Restart) {
        $restartAttempted = $true
        & pnputil.exe /restart-device $devices[0].InstanceId | Out-Null
        if ($LASTEXITCODE -eq 3010) { $result.RebootRequired = $true }
        elseif ($LASTEXITCODE -ne 0) { throw "VDD restart failed: $LASTEXITCODE" }
        [AndromonVddModeGuard]::RestoreLayout()
        $result.LayoutRestored = $true
    }
    $result.SettingsPath = $SettingsPath
    $result.Added = $added
    if ($existed) { $result.BackupPath = $backup }
    $result.Succeeded = $true
} catch {
    $failure = $_.Exception.Message
    $result.Error = $failure
    try {
        if ($configurationWritten) {
            if ($existed) { Copy-Item -LiteralPath $backup -Destination $SettingsPath -Force }
            else { Remove-Item -LiteralPath $SettingsPath }
        }
        if ($registryChanged) {
            if ($oldDirectory) { Set-ItemProperty -LiteralPath $settingsKey -Name VDDPATH -Value $oldDirectory }
            else { Remove-ItemProperty -LiteralPath $settingsKey -Name VDDPATH }
        }
        if ($restartAttempted) { & pnputil.exe /restart-device $devices[0].InstanceId | Out-Null; [AndromonVddModeGuard]::RestoreLayout() }
        $result.RolledBack = $true
    } catch { $result.RollbackError = $_.Exception.Message }
    throw $failure
} finally {
    $result | ConvertTo-Json -Depth 3 | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
