[CmdletBinding()]
param(
    [Parameter(Mandatory)][int]$InterfaceIndex,
    [Parameter(Mandatory)][string]$ExpectedDeviceId,
    [Parameter(Mandatory)][string]$ResultPath
)

$ErrorActionPreference = 'Stop'
$address = '192.168.42.2'
$peer = '192.168.42.129'
$report = [ordered]@{ InterfaceIndex = $InterfaceIndex; LocalAddress = $address; PeerAddress = $peer; AddressAdded = $false; Restored = $false }
$originalDhcp = $null
$added = $false
try {
    $identity = Get-CimInstance Win32_NetworkAdapter -Filter "InterfaceIndex=$InterfaceIndex"
    if ($identity.PNPDeviceID -ne $ExpectedDeviceId -or $ExpectedDeviceId -notmatch '^USB\\VID_17EF&PID_79E4&MI_00\\') {
        throw 'The selected adapter is not the expected Lenovo USB RNDIS interface.'
    }
    $adapter = Get-NetAdapter -InterfaceIndex $InterfaceIndex
    if ($adapter.Status -ne 'Up') { throw 'USB adapter is disconnected.' }
    $originalDhcp = (Get-NetIPInterface -InterfaceIndex $InterfaceIndex -AddressFamily IPv4).Dhcp
    $addresses = @(Get-NetIPAddress -InterfaceIndex $InterfaceIndex -AddressFamily IPv4)
    if ($addresses | Where-Object { $_.IPAddress -notlike '169.254.*' }) {
        throw 'USB already has a configured IPv4 address; no changes made.'
    }
    if (Get-NetRoute -InterfaceIndex $InterfaceIndex -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue) {
        throw 'USB has a default route; refusing to alter it.'
    }
    if (Get-NetRoute -AddressFamily IPv4 | Where-Object { $_.InterfaceIndex -ne $InterfaceIndex -and $_.DestinationPrefix -in @('192.168.42.0/24','192.168.42.129/32') }) {
        throw 'The diagnostic subnet is already routed through another interface.'
    }
    $report.OriginalDhcp = [string]$originalDhcp
    $report.OriginalAddresses = @($addresses.IPAddress)
    New-NetIPAddress -InterfaceIndex $InterfaceIndex -IPAddress $address -PrefixLength 24 -SkipAsSource $true -PolicyStore ActiveStore | Out-Null
    $added = $true
    $report.AddressAdded = $true
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        Start-Sleep -Milliseconds 200
        $state = (Get-NetIPAddress -InterfaceIndex $InterfaceIndex -IPAddress $address).AddressState
    } while ($state -eq 'Tentative' -and [DateTime]::UtcNow -lt $deadline)
    if ($state -ne 'Preferred') { throw "Diagnostic address is not usable: $state" }
    $report.Ping = @(& ping.exe -4 -S $address -n 2 -w 800 $peer)
    $report.PingExitCode = $LASTEXITCODE
    $neighbor = Get-NetNeighbor -InterfaceIndex $InterfaceIndex -IPAddress $peer -ErrorAction SilentlyContinue
    $report.Neighbor = @($neighbor | Select-Object IPAddress,LinkLayerAddress,State)
    $report.PeerResponded = [bool]($neighbor | Where-Object { $_.State -in @('Reachable','Stale','Delay','Probe') -and $_.LinkLayerAddress -notmatch '^(00[:-]){5}00$' })
} catch {
    $report.Error = $_.Exception.Message
} finally {
    try {
        if ($added) {
            Get-NetIPAddress -InterfaceIndex $InterfaceIndex -IPAddress $address -PolicyStore ActiveStore | Remove-NetIPAddress -Confirm:$false
            Set-NetIPInterface -InterfaceIndex $InterfaceIndex -AddressFamily IPv4 -Dhcp $originalDhcp -PolicyStore ActiveStore
            $report.Restored = $true
        } else { $report.Restored = $true }
    } catch { $report.RestoreError = $_.Exception.Message }
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
if ($report.Error -or -not $report.Restored) { exit 1 }
