# Read-only network mocks: this test must never call real network configuration cmdlets.
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$projectRoot=Split-Path -Parent $PSScriptRoot
$work=Join-Path $projectRoot ('host\target\network-setup-test-'+[Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$state=Join-Path $work 'usb-network.json'
$result=Join-Path $work 'result.json'
$AndromonNetworkTestRules=[Collections.Generic.List[object]]::new()
$AndromonNetworkTestState=[pscustomobject]@{ Restores=0 }
$AndromonNetworkTestMode='new-port'
function Get-CimInstance { param($ClassName) if($AndromonNetworkTestMode -eq 'new-port') { [pscustomobject]@{PNPDeviceID='USB\NEW';Name='Remote NDIS';InterfaceIndex=11} } }
function Get-NetAdapter { param($InterfaceIndex) [pscustomobject]@{Status='Up';Name='USB Test';ifIndex=11} }
function Get-NetIPInterface { param($InterfaceIndex,$AddressFamily) [pscustomobject]@{Dhcp='Enabled'} }
function Get-NetIPAddress { param($InterfaceIndex,$AddressFamily,$IPAddress) [pscustomobject]@{IPAddress='192.168.42.2';PrefixLength=24;InterfaceAlias='USB Test';InterfaceIndex=11} }
function Get-NetRoute { param($InterfaceIndex,$AddressFamily,$DestinationPrefix) }
function Get-NetFirewallRule { param($Name) }
function New-NetFirewallRule { param($Name,$DisplayName,$Group,$Program,$InterfaceAlias,$LocalAddress,$RemoteAddress,$Protocol,$LocalPort,$Profile,$Enabled,$Action,$Direction) $AndromonNetworkTestRules.Add([pscustomobject]@{Name=$Name;Local=$LocalAddress;Remote=$RemoteAddress;Ports=$LocalPort;Profile=$Profile}) }
function Remove-NetFirewallRule { [CmdletBinding()]param([Parameter(ValueFromPipeline)]$InputObject) process{} }
function Remove-NetIPAddress { [CmdletBinding()]param([Parameter(ValueFromPipeline)]$InputObject,[switch]$Confirm) process{throw 'Unexpected address removal'} }
function Set-NetIPInterface { param($InterfaceIndex,$AddressFamily,$Dhcp) $AndromonNetworkTestState.Restores++ }
function New-NetIPAddress { param($InterfaceIndex,$IPAddress,$PrefixLength) throw 'Unexpected address creation' }
function Get-Item { [CmdletBinding()]param($LiteralPath) [pscustomobject]@{VersionInfo=[pscustomobject]@{ProductName='Andromon Host'}} }

@{DeviceId='USB\OLD';Address='192.168.42.2';CreatedAddress=$true;OriginalDhcp='Enabled'} | ConvertTo-Json | Set-Content -LiteralPath $state -Encoding utf8
& (Join-Path $PSScriptRoot 'configure-usb.ps1') -ExecutablePath (Join-Path $projectRoot 'host\target\release\andromon-host.exe') -ResultPath $result -StatePath $state
$report=Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
if(-not $report.Success -or $report.Address -ne '192.168.42.2'){throw 'New USB port could not be configured'}
$saved=Get-Content -LiteralPath $state -Raw | ConvertFrom-Json
if(@($saved.Networks).Count -ne 2){throw 'Old restoration record was not preserved'}
if($AndromonNetworkTestRules.Count -ne 2 -or $AndromonNetworkTestRules[0].Remote -ne '192.168.42.0/24' -or $AndromonNetworkTestRules[0].Ports -ne '44777-44778'){throw 'USB firewall scope is incorrect'}
$AndromonNetworkTestMode='missing'
& (Join-Path $PSScriptRoot 'configure-usb.ps1') -ExecutablePath (Join-Path $projectRoot 'host\target\release\andromon-host.exe') -ResultPath $result -StatePath $state -Remove
$report=Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
if(-not $report.Success -or $AndromonNetworkTestState.Restores -ne 0){throw 'Disconnected USB prevents Wi-Fi selection or changes unrelated settings'}
$saved=Get-Content -LiteralPath $state -Raw | ConvertFrom-Json
if(@($saved.Networks).Count -ne 1 -or $saved.Networks[0].DeviceId -ne 'USB\OLD'){throw 'Deferred restoration record was lost'}
$AndromonNetworkTestRules.Clear()
& (Join-Path $PSScriptRoot 'configure-firewall.ps1') -ExecutablePath (Join-Path $projectRoot 'host\target\release\andromon-host.exe') -LocalAddress '192.168.42.2' -ResultPath $result
$report=Get-Content -LiteralPath $result -Raw | ConvertFrom-Json
if(-not $report.Success -or $AndromonNetworkTestRules.Count -ne 2){throw 'LAN firewall setup failed'}
if($AndromonNetworkTestRules[0].Profile -ne 'Any' -or $AndromonNetworkTestRules[0].Remote -ne '192.168.42.0/24' -or $AndromonNetworkTestRules[0].Local -ne '192.168.42.2'){throw 'LAN firewall does not constrain the interface and subnet'}
Write-Output 'NETWORK_SETUP_NEW_PORT_DEFERRED_RESET_AND_FIREWALL_SCOPE=passed'
