[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][int]$HostProcessId,
    [Parameter(Mandatory)][string]$ResultPath,
    [switch]$SkipUdpFallback,
    [string]$LocalAddress='192.168.42.2',
    [string]$PeerAddress='192.168.42.129',
    [ValidateSet('USB','WIFI')][string]$Transport='USB'
)
$ErrorActionPreference = 'Stop'
$localAddress = ([ipaddress]::Parse($LocalAddress)).ToString()
$peerAddress = ([ipaddress]::Parse($PeerAddress)).ToString()
if($localAddress -eq $peerAddress -or ([ipaddress]$localAddress).AddressFamily -ne 'InterNetwork' -or ([ipaddress]$peerAddress).AddressFamily -ne 'InterNetwork'){throw 'Two distinct IPv4 endpoints are required.'}
$rulePrefix = 'Andromon.Acceptance.' + [guid]::NewGuid().ToString('N')
$ruleNames = @()
$report = [ordered]@{ Success=$false; State='Starting'; Transport=$Transport;LocalAddress=$localAddress;PeerAddress=$peerAddress;UdpFallback=$false;NetworkRestored=$false }

function Save-Report { $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $ResultPath -Encoding utf8 }
function Get-Channels {
    @(Get-NetTCPConnection -OwningProcess $HostProcessId -State Established -ErrorAction SilentlyContinue |
        Where-Object { $_.LocalAddress -eq $localAddress -and $_.RemoteAddress -eq $peerAddress -and $_.LocalPort -in 44777,44778 } |
        Sort-Object LocalPort | Select-Object LocalPort,RemotePort)
}
function Get-VideoUdp {
    @(Get-NetUDPEndpoint -OwningProcess $HostProcessId -ErrorAction SilentlyContinue |
        Where-Object { $_.LocalAddress -eq $localAddress -and $_.LocalPort -ne 44780 })
}
function Add-TestRule([string]$Suffix,[string]$Protocol,[string[]]$Ports,[string]$Direction='Outbound') {
    $name = $rulePrefix + '.' + $Suffix
    $script:ruleNames += $name
    New-NetFirewallRule -Name $name -DisplayName 'Andromon temporary packet-loss acceptance test' `
        -Program $executable -InterfaceAlias $adapter.Name -LocalAddress $localAddress -RemoteAddress $peerAddress `
        -Protocol $Protocol -LocalPort $Ports -Direction $Direction -Action Block -Profile Any | Out-Null
    return $name
}
function Remove-TestRule([string]$Name) {
    if (-not $Name.StartsWith($rulePrefix + '.')) { throw 'Unexpected firewall rule name' }
    Get-NetFirewallRule -Name $Name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
}
try {
    $executable = (Resolve-Path -LiteralPath $ExecutablePath).Path
    $process = Get-Process -Id $HostProcessId
    if ($process.Path -ne $executable -or (Get-Item -LiteralPath $executable).VersionInfo.ProductName -ne 'Andromon Host') {
        throw 'Unexpected host process or executable'
    }
    $ip = Get-NetIPAddress -IPAddress $localAddress -AddressFamily IPv4
    $identity = Get-CimInstance Win32_NetworkAdapter -Filter "InterfaceIndex=$($ip.InterfaceIndex)"
    if ($Transport -eq 'USB' -and $identity.PNPDeviceID -notmatch '^USB\\VID_17EF&PID_79E4&MI_00\\') { throw 'Unexpected USB interface' }
    if ($Transport -eq 'WIFI' -and -not $identity.PhysicalAdapter) { throw 'Wi-Fi acceptance requires the physical LAN interface, not a virtual or VPN adapter.' }
    $adapter = Get-NetAdapter -InterfaceIndex $ip.InterfaceIndex
    if ($adapter.Status -ne 'Up') { throw 'USB link is not active' }
    $original = @(Get-Channels)
    $video = @(Get-VideoUdp)
    if ($original.Count -ne 2 -or (-not $SkipUdpFallback -and $video.Count -ne 1)) { throw 'One active video session is required' }
    $report.Before = $original
    $report.OriginalUdpPort = if ($video.Count) { $video[0].LocalPort } else { $null }
    $originalJson = ConvertTo-Json -InputObject $original -Compress

    if (-not $SkipUdpFallback) {
    $report.State = 'TestingUdpFallback'; Save-Report
    $udpRule = Add-TestRule 'UdpFallback' 'UDP' @([string]$video[0].LocalPort)
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 500
        $channels = @(Get-Channels)
        $currentVideo = @(Get-VideoUdp)
        if ($channels.Count -eq 2 -and (ConvertTo-Json -InputObject $channels -Compress) -eq $originalJson -and $currentVideo.Count -eq 0) {
            $report.UdpFallback = $true
            break
        }
    } while ([DateTime]::UtcNow -lt $deadline)
    Remove-TestRule $udpRule
    if (-not $report.UdpFallback) { throw 'UDP did not return to TCP on the same pair of connections' }
    } else { $report.UdpFallbackSkipped = $true }

    $report.State = 'TestingNetworkGap'; Save-Report
    . (Join-Path $PSScriptRoot 'tcp-recovery-test-helpers.ps1')
    $tcpRule = Add-TestRule 'NetworkTcp' 'TCP' @('44777-44778') 'Inbound'
    $tcpOutboundRule = Add-TestRule 'NetworkTcpOutbound' 'TCP' @('44777-44778') 'Outbound'
    $allUdpRule = Add-TestRule 'NetworkUdp' 'UDP' @('Any')
    $report.ClosedChannels = @(Reset-AndromonTcpChannels $executable $HostProcessId $localAddress $peerAddress)
    $gapStarted = [DateTime]::UtcNow
    $deadline = $gapStarted.AddSeconds(20)
    $observedBreak = (@(Get-Channels).Count -lt 2)
    do {
        Start-Sleep -Milliseconds 500
        $channels = @(Get-Channels)
        if ($channels.Count -lt 2 -or (ConvertTo-Json -InputObject $channels -Compress) -ne $originalJson) { $observedBreak = $true }
    } while ([DateTime]::UtcNow -lt $deadline)
    Remove-TestRule $tcpRule
    Remove-TestRule $tcpOutboundRule
    Remove-TestRule $allUdpRule
    $report.ObservedBreak = $observedBreak
    $report.State = 'WaitingForReconnect'; Save-Report
    $deadline = [DateTime]::UtcNow.AddSeconds(40)
    $stableSince=$null
    $previous=''
    do {
        Start-Sleep -Milliseconds 500
        $channels = @(Get-Channels)
        if ($observedBreak -and $channels.Count -eq 2 -and (ConvertTo-Json -InputObject $channels -Compress) -ne $originalJson) {
            $current=ConvertTo-Json -InputObject $channels -Compress
            if($current -ne $previous -or -not $stableSince){$stableSince=[DateTime]::UtcNow}
            $previous=$current
            if(([DateTime]::UtcNow-$stableSince).TotalSeconds -ge 3){$report.NetworkRestored = $true;break}
        } else {
            $stableSince=$null
        }
    } while ([DateTime]::UtcNow -lt $deadline)
    $report.After = $channels
    $report.ElapsedSeconds = ([DateTime]::UtcNow - $gapStarted).TotalSeconds
    Start-Sleep -Seconds 1
    $report.AfterUdpPorts = @((Get-VideoUdp).LocalPort)
    if (-not $report.NetworkRestored) { throw 'Tablet did not reconnect after the network gap' }
    $report.Success = $true
    $report.State = 'Passed'
} catch {
    $report.State = 'Failed'
    $report.Error = $_.Exception.Message
} finally {
    foreach ($name in $ruleNames) { Remove-TestRule $name }
    $report.RemainingRules = @(Get-NetFirewallRule -Name ($rulePrefix + '.*') -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
    Save-Report
}
