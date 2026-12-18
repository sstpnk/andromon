[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][string]$ResultPath,
    [ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$ExpectedHash = '8673A05A8C481E139E7DF80D82C597170F1BE1309E4DEE3945A5AB7B9E3C7384',
    [switch]$Update,
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$names = @('Andromon.ClientTest.TCP','Andromon.ClientTest.UDP')
$result = @{ Succeeded = $false; Removed = [bool]$Remove }
try {
    $principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator rights are required.' }
    if ($Remove) {
        foreach ($name in $names) { Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule }
    } else {
        $executable = (Resolve-Path -LiteralPath $ExecutablePath).Path
        if ((Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash -ne $ExpectedHash) { throw 'Unexpected host executable.' }
        if (-not (Get-NetIPAddress -InterfaceAlias Ethernet -IPAddress '192.168.1.17' -ErrorAction SilentlyContinue)) { throw 'The verified LAN address is no longer present.' }
        $existing = @(Get-NetFirewallRule -Name $names -ErrorAction SilentlyContinue)
        if ($existing.Count -gt 0) {
            if (-not $Update -or $existing.Count -ne 2 -or @($existing | Where-Object { $_.Group -ne 'Andromon client test' }).Count -gt 0) { throw 'Unexpected existing rules; refusing to replace them.' }
            $existing | Get-NetFirewallApplicationFilter | Set-NetFirewallApplicationFilter -Program $executable
            Get-NetFirewallRule -Name 'Andromon.ClientTest.UDP' | Get-NetFirewallAddressFilter | Set-NetFirewallAddressFilter -LocalAddress @('192.168.1.17','192.168.1.255')
            $result.Succeeded = $true
            return
        }
        $created = @()
        try {
            foreach ($protocol in @('TCP','UDP')) {
                $name = "Andromon.ClientTest.$protocol"
                $ports = if ($protocol -eq 'TCP') { @(44777,44778) } else { @(44780) }
                $localAddresses = if ($protocol -eq 'TCP') { @('192.168.1.17') } else { @('192.168.1.17','192.168.1.255') }
                New-NetFirewallRule -Name $name -DisplayName "Andromon client test ($protocol)" -Group 'Andromon client test' -Direction Inbound -Action Allow -Enabled True -Profile Private,Public -InterfaceAlias Ethernet -Program $executable -Protocol $protocol -LocalPort $ports -LocalAddress $localAddresses -RemoteAddress '192.168.1.0/24' | Out-Null
                $created += $name
            }
        } catch {
            foreach ($name in $created) { Remove-NetFirewallRule -Name $name }
            throw
        }
    }
    $result.Succeeded = $true
} catch {
    $result.Error = $_.Exception.Message
    throw
} finally {
    $result | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
