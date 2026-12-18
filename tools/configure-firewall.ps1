[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$names = @('Andromon.Host.TCP', 'Andromon.Host.UDP')
if ($Remove) {
    foreach ($name in $names) {
        Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    }
    return
}
$executable = (Resolve-Path -LiteralPath $ExecutablePath -ErrorAction Stop).Path
foreach ($protocol in @('TCP', 'UDP')) {
    $name = 'Andromon.Host.' + $protocol
    $existing = Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
    if ($existing) {
        $existing | Set-NetFirewallRule -Program $executable -Direction Inbound -Action Allow -Profile Private -RemoteAddress LocalSubnet -Enabled True -Protocol $protocol | Out-Null
    } else {
        New-NetFirewallRule -Name $name -DisplayName ('Andromon Host (' + $protocol + ', local network)') -Group 'Andromon Host' -Program $executable -Direction Inbound -Action Allow -Profile Private -RemoteAddress LocalSubnet -Protocol $protocol -Enabled True | Out-Null
    }
}
