[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$SetupPath,
    [Parameter(Mandatory)][string]$ResultPath,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedExecutableHash
)
$ErrorActionPreference = 'Stop'
$report = [ordered]@{Succeeded=$false; Installed=$false; Removed=$false}
$registryPath = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon'
$ruleNames = @('Andromon.Host.TCP','Andromon.Host.UDP')
$installDirectory = Join-Path $env:ProgramFiles ('Andromon-Acceptance-' + [Guid]::NewGuid().ToString('N'))
try {
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This acceptance test requires an administrator token.' }
    if (Test-Path -LiteralPath $registryPath) { throw 'An Andromon installation already exists; refusing to replace it.' }
    if (Get-NetFirewallRule -Name $ruleNames -ErrorAction SilentlyContinue) { throw 'Andromon firewall rules already exist; refusing to replace them.' }
    if ((Get-ItemProperty -LiteralPath 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Run').PSObject.Properties['Andromon']) { throw 'Andromon autostart already exists.' }
    $driverBefore = @(Get-PnpDevice -Class Display -PresentOnly | ForEach-Object { $_.InstanceId } | Sort-Object)
    $existingVdd = Get-PnpDevice -Class Display -PresentOnly | Where-Object {
        $hardware = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue
        $_.Status -eq 'OK' -and $hardware.Data -contains 'Root\SudoMaker\SudoVDA'
    }
    if (-not $existingVdd) { throw 'This test requires an existing healthy VDD so it can leave the driver installation unchanged.' }
    $setup = (Resolve-Path -LiteralPath $SetupPath).Path
    $process = Start-Process -FilePath $setup -ArgumentList '/S',('/D=' + $installDirectory) -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(90000)) { throw 'Installer did not exit within 90 seconds.' }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "Installer exit code: $($process.ExitCode)" }
    $report.Installed = $true
    $executable = Join-Path $installDirectory 'andromon-host.exe'
    if (-not (Test-Path -LiteralPath $executable)) { throw 'Installed executable is missing.' }
    if ((Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash -ne $ExpectedExecutableHash) { throw 'Installed EXE differs from the verified release.' }
    $report.ExecutableHashVerified = $true
    if ((Get-ItemPropertyValue -LiteralPath $registryPath -Name InstallLocation) -ne $installDirectory) { throw 'Uninstall registration has the wrong directory.' }
    $driverResult = Get-Content -LiteralPath (Join-Path $installDirectory 'driver-install-result.json') -Raw | ConvertFrom-Json
    if (-not $driverResult.Succeeded -or -not $driverResult.AlreadyInstalled) { throw 'Installer did not reuse the existing VDD.' }
    foreach ($name in $ruleNames) {
        $rule = Get-NetFirewallRule -Name $name
        if ($rule.Profile -ne 'Private' -or $rule.Enabled -ne 'True' -or $rule.Action -ne 'Allow') { throw "Unexpected firewall policy: $name" }
        if ($rule.Direction -ne 'Inbound') { throw "Wrong firewall direction: $name" }
        $allowedProtocols = if ($name.EndsWith('.TCP')) { @('TCP','6') } else { @('UDP','17') }
        if (($rule | Get-NetFirewallPortFilter).Protocol -notin $allowedProtocols) { throw "Wrong firewall protocol: $name" }
        if (($rule | Get-NetFirewallApplicationFilter).Program -ne $executable) { throw "Wrong firewall application: $name" }
        if (($rule | Get-NetFirewallAddressFilter).RemoteAddress -notcontains 'LocalSubnet') { throw "Wrong firewall scope: $name" }
    }
    $report.FirewallVerified = $true
    $shortcut = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Andromon\Andromon Host.lnk'
    if (-not (Test-Path -LiteralPath $shortcut)) { throw 'Start menu shortcut is missing.' }
    if ((Get-ItemProperty -LiteralPath 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Run').PSObject.Properties['Andromon']) { throw 'Default installation unexpectedly enabled autostart.' }
    $report.ShortcutVerified = $true
    $uninstaller = Join-Path $installDirectory 'Uninstall.exe'
    $process = Start-Process -FilePath $uninstaller -ArgumentList '/S' -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(30000)) { throw 'Uninstaller did not return.' }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ((Test-Path -LiteralPath $registryPath) -or (Test-Path -LiteralPath $executable)) {
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Uninstall did not remove the application and its registration.' }
        Start-Sleep -Milliseconds 100
    }
    if (Get-NetFirewallRule -Name $ruleNames -ErrorAction SilentlyContinue) { throw 'Uninstall left firewall rules.' }
    if (Test-Path -LiteralPath $shortcut) { throw 'Uninstall left the Start menu shortcut.' }
    $driverAfter = @(Get-PnpDevice -Class Display -PresentOnly | ForEach-Object { $_.InstanceId } | Sort-Object)
    if (Compare-Object $driverBefore $driverAfter) { throw 'Display devices changed during the installer test.' }
    $report.Removed = $true
    $report.DriverPreserved = $true
    $report.Succeeded = $true
} catch {
    $report.Error = $_.Exception.Message
} finally {
    $report.InstallDirectory = $installDirectory
    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
if (-not $report.Succeeded) { exit 1 }
