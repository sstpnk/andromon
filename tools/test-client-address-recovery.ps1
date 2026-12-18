[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][int]$HostProcessId,
    [Parameter(Mandatory)][string]$ResultPath
)
$ErrorActionPreference='Stop'
$oldAddress='192.168.42.2'
$newAddress='192.168.42.3'
$peerAddress='192.168.42.129'
$rulePrefix='Andromon.AddressTest.'+[guid]::NewGuid().ToString('N')
$ruleNames=@()
$aliasAdded=$false
$sourceChanged=$false
$report=[ordered]@{Success=$false;State='Starting'}
function Save-Report { $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $ResultPath -Encoding utf8 }
function Channels([string]$Address) {
    @(Get-NetTCPConnection -OwningProcess $HostProcessId -State Established -ErrorAction SilentlyContinue |
        Where-Object {$_.LocalAddress -eq $Address -and $_.RemoteAddress -eq $peerAddress -and $_.LocalPort -in 44777,44778} |
        Sort-Object LocalPort | Select-Object LocalAddress,RemoteAddress,LocalPort,RemotePort)
}
function Wait-Channels([string]$Address) {
    $deadline=[DateTime]::UtcNow.AddSeconds(40)
    $stableSince=$null
    $previous=''
    do {
        Start-Sleep -Milliseconds 500
        $current=@(Channels $Address)
        $identity=($current.RemotePort -join ',')
        if($current.Count -eq 2) {
            if($identity -ne $previous -or -not $stableSince){$stableSince=[DateTime]::UtcNow}
            if(([DateTime]::UtcNow-$stableSince).TotalSeconds -ge 3){return $current}
        } else {$stableSince=$null}
        $previous=$identity
    } while([DateTime]::UtcNow -lt $deadline)
    return @()
}
function Other-NetworkState {
    @{
        Addresses=@(Get-NetIPAddress -AddressFamily IPv4 | Where-Object InterfaceIndex -ne $ip.InterfaceIndex | Sort-Object InterfaceIndex,IPAddress | Select-Object InterfaceIndex,IPAddress,PrefixLength,SkipAsSource)
        Routes=@(Get-NetRoute -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' | Sort-Object InterfaceIndex,NextHop | Select-Object InterfaceIndex,NextHop,RouteMetric)
    } | ConvertTo-Json -Depth 4 -Compress
}
function Add-Rule([string]$Suffix,[string[]]$Address,[string]$Protocol,[string[]]$Ports,[string]$Action) {
    $name=$rulePrefix+'.'+$Suffix
    $script:ruleNames+=$name
    New-NetFirewallRule -Name $name -DisplayName 'Andromon temporary USB address acceptance test' -Program $executable `
        -InterfaceAlias $adapter.Name -LocalAddress $Address -RemoteAddress $peerAddress -Protocol $Protocol -LocalPort $Ports `
        -Direction Inbound -Action $Action -Profile Any | Out-Null
    return $name
}
function Restore-Address {
    if($script:sourceChanged) {
        Set-NetIPAddress -InterfaceIndex $ip.InterfaceIndex -IPAddress $oldAddress -PolicyStore ActiveStore -SkipAsSource $originalSkip
        $script:sourceChanged=$false
    }
    if($script:aliasAdded) {
        Get-NetIPAddress -InterfaceIndex $ip.InterfaceIndex -IPAddress $newAddress -PolicyStore ActiveStore -ErrorAction SilentlyContinue | Remove-NetIPAddress -Confirm:$false
        $script:aliasAdded=$false
    }
}
try {
    $executable=(Resolve-Path -LiteralPath $ExecutablePath).Path
    if((Get-Process -Id $HostProcessId).Path -ne $executable){throw 'Unexpected host executable'}
    $ip=Get-NetIPAddress -IPAddress $oldAddress -AddressFamily IPv4 -PolicyStore ActiveStore
    if(@($ip).Count -ne 1 -or $ip.PrefixLength -ne 24){throw 'Unexpected original USB address'}
    $identity=Get-CimInstance Win32_NetworkAdapter -Filter "InterfaceIndex=$($ip.InterfaceIndex)"
    if($identity.PNPDeviceID -notmatch '^USB\\VID_17EF&PID_79E4&MI_00\\'){throw 'Unexpected USB interface'}
    $adapter=Get-NetAdapter -InterfaceIndex $ip.InterfaceIndex
    if($adapter.Status -ne 'Up'){throw 'USB is disconnected'}
    if(Get-NetIPAddress -IPAddress $newAddress -ErrorAction SilentlyContinue){throw 'Test address already exists'}
    if(Get-NetRoute -InterfaceIndex $ip.InterfaceIndex -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue){throw 'USB is used as an internet route'}
    if(@(Channels $oldAddress).Count -ne 2){throw 'No connected tablet to test'}
    $originalSkip=[bool]$ip.SkipAsSource
    $before=Other-NetworkState
    . (Join-Path $PSScriptRoot 'tcp-recovery-test-helpers.ps1')
    $report.State='ChangingAddress';Save-Report
    $aliasAdded=$true
    New-NetIPAddress -InterfaceIndex $ip.InterfaceIndex -IPAddress $newAddress -PrefixLength 24 -SkipAsSource $false -PolicyStore ActiveStore | Out-Null
    $dadDeadline=[DateTime]::UtcNow.AddSeconds(5)
    do {
        Start-Sleep -Milliseconds 100
        $newIp=Get-NetIPAddress -InterfaceIndex $ip.InterfaceIndex -IPAddress $newAddress -PolicyStore ActiveStore
    } while($newIp.AddressState -eq 'Tentative' -and [DateTime]::UtcNow -lt $dadDeadline)
    if($newIp.AddressState -ne 'Preferred'){throw 'The temporary USB address did not become usable'}
    $sourceChanged=$true
    Set-NetIPAddress -InterfaceIndex $ip.InterfaceIndex -IPAddress $oldAddress -PolicyStore ActiveStore -SkipAsSource $true
    $source=@(Find-NetRoute -RemoteIPAddress $peerAddress | Where-Object IPAddress -eq $newAddress)
    if(-not $source.Count){throw 'The new address is not selected for UDP discovery replies'}
    [void](Add-Rule 'NewTcp' $newAddress 'TCP' @('44777-44778') 'Allow')
    [void](Add-Rule 'NewDiscovery' @($newAddress,'192.168.42.255') 'UDP' @('44780') 'Allow')
    $oldBlock=Add-Rule 'OldTcp' $oldAddress 'TCP' @('44777-44778') 'Block'
    $report.ClosedChannels=@(Reset-AndromonTcpChannels $executable $HostProcessId $oldAddress $peerAddress)
    $switchWatch=[Diagnostics.Stopwatch]::StartNew()
    $report.State='WaitingForNewAddress';Save-Report
    $report.NewAddressChannels=@(Wait-Channels $newAddress)
    $report.NewAddressElapsedSeconds=$switchWatch.Elapsed.TotalSeconds
    if($report.NewAddressChannels.Count -ne 2){throw 'Tablet did not find the new host address'}
    $report.NewAddressUdpPorts=@(Get-NetUDPEndpoint -OwningProcess $HostProcessId -ErrorAction SilentlyContinue |
        Where-Object {$_.LocalAddress -eq $newAddress -and $_.LocalPort -ne 44780} | Select-Object -ExpandProperty LocalPort)
    $report.State='RestoringOriginalAddress';Save-Report
    Get-NetFirewallRule -Name $oldBlock | Remove-NetFirewallRule
    $report.ClosedNewChannels=@(Reset-AndromonTcpChannels $executable $HostProcessId $newAddress $peerAddress)
    Restore-Address
    $switchWatch.Restart()
    $report.OriginalAddressChannels=@(Wait-Channels $oldAddress)
    $report.OriginalAddressElapsedSeconds=$switchWatch.Elapsed.TotalSeconds
    if($report.OriginalAddressChannels.Count -ne 2){throw 'Tablet did not return to the original address'}
    $report.OriginalAddressUdpPorts=@(Get-NetUDPEndpoint -OwningProcess $HostProcessId -ErrorAction SilentlyContinue |
        Where-Object {$_.LocalAddress -eq $oldAddress -and $_.LocalPort -ne 44780} | Select-Object -ExpandProperty LocalPort)
    $report.Success=$true
    $report.State='Passed'
} catch {
    $report.State='Failed';$report.Error=$_.Exception.Message
    $report.ErrorLocation=$_.InvocationInfo.PositionMessage
    $report.ErrorId=$_.FullyQualifiedErrorId
} finally {
    foreach($name in $ruleNames){Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule}
    try { Restore-Address } catch { $report.Success=$false;$report.CleanupError=$_.Exception.Message }
    if($before){$report.OtherNetworksUnchanged=((Other-NetworkState) -eq $before)}
    $report.RemainingRules=@(Get-NetFirewallRule -Name ($rulePrefix+'.*') -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
    Save-Report
}
