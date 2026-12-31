[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [switch]$Remove,
    [string]$LocalAddress,
    [string]$ResultPath
)

$ErrorActionPreference = 'Stop'
$report = [ordered]@{ Success = $false; Message = ''; Address = $null }
try {
    $names = @('Andromon.Host.TCP', 'Andromon.Host.UDP')
    if ($Remove) {
        foreach ($name in $names) { Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule }
        return
    }
    $executable = (Resolve-Path -LiteralPath $ExecutablePath -ErrorAction Stop).Path
    $scope = @{ Profile='Private'; RemoteAddress='LocalSubnet'; LocalAddress='Any'; InterfaceAlias='Any' }
    if ($LocalAddress) {
        $ip = Get-NetIPAddress -IPAddress $LocalAddress -AddressFamily IPv4 -ErrorAction Stop
        if (@($ip).Count -ne 1) { throw 'Expected one active local IPv4 address.' }
        $bytes = [Net.IPAddress]::Parse($LocalAddress).GetAddressBytes()
        $broadcast = $bytes.Clone()
        for ($i=0; $i -lt 4; $i++) {
            $bits = [Math]::Min(8,[Math]::Max(0,$ip.PrefixLength-$i*8))
            $mask = (0xff -shl (8-$bits)) -band 0xff
            $bytes[$i] = $bytes[$i] -band $mask
            $broadcast[$i] = $bytes[$i] -bor (0xff -bxor $mask)
        }
        $scope = @{ Profile='Any'; RemoteAddress=(([Net.IPAddress]::new($bytes)).ToString()+'/'+$ip.PrefixLength); LocalAddress=$LocalAddress; InterfaceAlias=$ip.InterfaceAlias }
    }
    foreach ($protocol in @('TCP', 'UDP')) {
        $name = 'Andromon.Host.' + $protocol
        $ports = if ($protocol -eq 'TCP') { '44777-44778' } else { @('44780','5353') }
        $protocolScope = $scope.Clone()
        if ($LocalAddress -and $protocol -eq 'UDP') {
            $protocolScope.LocalAddress = @($LocalAddress,([Net.IPAddress]::new($broadcast)).ToString(),'224.0.0.251')
        }
        $existing = Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
        if ($existing) {
            $existing | Set-NetFirewallRule -Program $executable -Direction Inbound -Action Allow @protocolScope -LocalPort $ports -Enabled True -Protocol $protocol | Out-Null
        } else {
            New-NetFirewallRule -Name $name -DisplayName ('Andromon Host ('+$protocol+', local network)') -Group 'Andromon Host' -Program $executable -Direction Inbound -Action Allow @protocolScope -LocalPort $ports -Enabled True -Protocol $protocol | Out-Null
        }
    }
    $report.Success = $true
    $report.Message = 'Локальная сеть настроена. На планшете выберите Wi-Fi и обновите список ПК. Правила разрешают только Andromon; профиль сети не изменён.'
} catch { $report.Message = $_.Exception.Message }
if ($ResultPath) { $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8 }
if (-not $report.Success) { throw $report.Message }
