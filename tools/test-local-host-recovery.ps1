[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][int]$HostProcessId,
    [Parameter(Mandatory)][string]$LocalAddress,
    [Parameter(Mandatory)][string]$PeerAddress,
    [Parameter(Mandatory)][string]$ResultDirectory
)
$ErrorActionPreference='Stop'
New-Item -ItemType Directory -Path $ResultDirectory -Force | Out-Null
$report=[ordered]@{Succeeded=$false;State='Network';VirtualMachinesTouched=$false;CleanWindowsTested=$false}
function Save-Report { $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $ResultDirectory 'summary.json') -Encoding UTF8 }
try {
    Save-Report
    $network=Join-Path $ResultDirectory 'network.json'
    & (Join-Path $PSScriptRoot 'test-client-network-recovery.ps1') -ExecutablePath $ExecutablePath -HostProcessId $HostProcessId -ResultPath $network -Transport WIFI -LocalAddress $LocalAddress -PeerAddress $PeerAddress
    $report.Network=Get-Content -LiteralPath $network -Raw | ConvertFrom-Json
    if(-not $report.Network.Success){throw 'Network recovery did not pass; sleep was not requested.'}
    $report.State='Sleep';Save-Report
    $sleep=Join-Path $ResultDirectory 'suspend.json'
    & (Join-Path $PSScriptRoot 'test-host-suspend-resume.ps1') -ExecutablePath $ExecutablePath -HostProcessId $HostProcessId -LocalAddress $LocalAddress -PeerAddress $PeerAddress -ResultPath $sleep -SleepSeconds 20
    $report.Sleep=Get-Content -LiteralPath $sleep -Raw | ConvertFrom-Json
    if(-not $report.Sleep.Succeeded){throw 'Suspend/resume recovery did not pass.'}
    $report.Succeeded=$true;$report.State='Passed'
} catch {
    $report.State='Failed';$report.Error=$_.Exception.Message
} finally {
    $report.PersistentPolicy=@(Get-ExecutionPolicy -List | Where-Object Scope -In CurrentUser,LocalMachine | ForEach-Object {'{0}={1}' -f $_.Scope,$_.ExecutionPolicy})
    Save-Report
}
if(-not $report.Succeeded){exit 1}
