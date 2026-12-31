[CmdletBinding()]
param([Parameter(Mandatory)][string]$ResultPath, [switch]$RestoreLegacy)
$ErrorActionPreference='Stop'
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
if (-not ([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator permission is required for the driver migration.' }
function Has-HardwareId($Device, [string]$Id) {
    (Get-PnpDeviceProperty -InstanceId $Device.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction Stop).Data -contains $Id
}
if ($RestoreLegacy) {
    $previous=Get-Content -LiteralPath $ResultPath -Raw | ConvertFrom-Json
    foreach($id in $previous.DisabledLegacyDevices) {
        $device=Get-PnpDevice -InstanceId $id -ErrorAction Stop
        if (-not (Has-HardwareId $device 'Root\MttVDD')) { throw 'Rollback target is not the previous MttVDD adapter.' }
        Enable-PnpDevice -InstanceId $id -Confirm:$false -ErrorAction Stop
    }
    return
}
$devices=@(Get-PnpDevice -Class Display -PresentOnly)
$modern=@($devices | Where-Object { Has-HardwareId $_ 'Root\SudoMaker\SudoVDA' })
if ($modern.Count -ne 1 -or $modern[0].Status -ne 'OK') { throw 'SudoVDA must be installed and healthy before migration.' }
$legacy=@($devices | Where-Object { $_.Status -eq 'OK' -and (Has-HardwareId $_ 'Root\MttVDD') })
if ($legacy.Count -gt 1) { throw 'Ambiguous legacy adapters; no device has been changed.' }
if ($legacy.Count -eq 0 -and (Test-Path -LiteralPath $ResultPath)) { return }
. (Join-Path $PSScriptRoot 'display-layout.ps1')
[AndromonVddModeGuard]::CapturePhysicalLayout()
$disabled=@()
try {
    foreach($device in $legacy) {
        Disable-PnpDevice -InstanceId $device.InstanceId -Confirm:$false -ErrorAction Stop
        $disabled += $device.InstanceId
    }
    [AndromonVddModeGuard]::RestoreLayout()
    @{Succeeded=$true;DisabledLegacyDevices=$disabled;PhysicalLayoutRestored=$true;ModernInstanceId=$modern[0].InstanceId} | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
} catch {
    foreach($id in $disabled) { Enable-PnpDevice -InstanceId $id -Confirm:$false -ErrorAction Continue }
    try { [AndromonVddModeGuard]::RestoreLayout() } catch { Write-Warning $_ }
    throw
}
