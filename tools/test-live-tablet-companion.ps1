[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$HostTests,
    [Parameter(Mandatory)][string]$WorkerExecutable,
    [Parameter(Mandatory)][string]$DataDirectory,
    [Parameter(Mandatory)][string]$ResultPath
)
$ErrorActionPreference='Stop'
$ruleName='Andromon.LiveCompanion.'+[guid]::NewGuid().ToString('N')
$process=$null
$report=[ordered]@{Success=$false;State='Starting'}
try {
    $principal=[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if(-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw 'Administrator rights are required for the scoped temporary firewall rule'}
    if(Get-Process andromon-host -ErrorAction SilentlyContinue){throw 'Close the GUI host before the opt-in live test'}
    $native=(Resolve-Path -LiteralPath $HostTests).Path
    $worker=(Resolve-Path -LiteralPath $WorkerExecutable).Path
    foreach($executable in @($native,$worker)) {
        if((Get-Item -LiteralPath $executable).VersionInfo.ProductName -ne 'Andromon Host'){throw 'Unexpected executable'}
    }
    $data=(Resolve-Path -LiteralPath $DataDirectory).Path
    foreach($file in @('config.toml','identity-p256.key','trust.json')) {
        if(-not(Test-Path -LiteralPath (Join-Path $data $file))){throw 'Existing paired-host data is required'}
    }
    $ip=Get-NetIPAddress -IPAddress '192.168.42.2' -AddressFamily IPv4
    $device=Get-CimInstance Win32_NetworkAdapter -Filter "InterfaceIndex=$($ip.InterfaceIndex)"
    if($device.PNPDeviceID -notmatch '^USB\\VID_17EF&PID_79E4&MI_00\\' -or (Get-NetAdapter -InterfaceIndex $ip.InterfaceIndex).Status -ne 'Up'){throw 'The verified Lenovo USB network is unavailable'}
    New-NetFirewallRule -Name $ruleName -DisplayName 'Andromon temporary tablet and native companion acceptance' -Program $native -InterfaceAlias $ip.InterfaceAlias -LocalAddress '192.168.42.2' -RemoteAddress '192.168.42.129' -Protocol TCP -LocalPort 44777,44778 -Direction Inbound -Action Allow -Profile Any | Out-Null
    $env:ANDROMON_LIVE_DATA_DIR=$data
    $env:ANDROMON_WORKER_EXE=$worker
    $env:ANDROMON_TEST_HIDDEN='1'
    $output=Join-Path (Split-Path -Parent $ResultPath) 'live.txt'
    $errors=Join-Path (Split-Path -Parent $ResultPath) 'live-errors.txt'
    $process=Start-Process $native -ArgumentList @('real_tablet_and_native_companion','--ignored','--nocapture') -WindowStyle Hidden -RedirectStandardOutput $output -RedirectStandardError $errors -PassThru
    $null=$process.Handle
    $report.State='Testing';$report.ProcessId=$process.Id
    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    $deadline=[DateTime]::UtcNow.AddSeconds(90)
    while(-not $process.WaitForExit(500)) {
        if([DateTime]::UtcNow -gt $deadline){throw 'Live companion test timed out'}
    }
    $process.WaitForExit()
    $report.ExitCode=$process.ExitCode
    $report.NativePassed=(Get-Content -LiteralPath $output -Raw) -match 'LIVE_TABLET_AND_COMPANION=passed'
    if($report.ExitCode -ne 0 -or -not $report.NativePassed){throw "Live companion acceptance failed (exit=$($report.ExitCode)); see live-errors.txt"}
    $report.Success=$true;$report.State='Passed'
} catch {
    $report.State='Failed';$report.Error=$_.Exception.Message
} finally {
    if($process -and -not $process.HasExited){Stop-Process -Id $process.Id;$process.WaitForExit()}
    Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    $report.RemainingRule=[bool](Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue)
    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
