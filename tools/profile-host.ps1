[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$HostExecutable,
    [Parameter(Mandatory)][string]$HostTests,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [ValidateRange(15,120)][int]$Seconds=20,
    [ValidateSet('hardware','software')][string[]]$Encoders=@('hardware','software'),
    [ValidateSet('1280x800','1920x1080')][string[]]$Modes=@('1280x800','1920x1080')
)
$ErrorActionPreference='Stop'
if(Get-Process -Name andromon-host,andromon-host-test -ErrorAction SilentlyContinue){throw 'Close the host before profiling.'}
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class AndromonProfileErrors { [DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode); }'
[void][AndromonProfileErrors]::SetErrorMode(0x8003)
$work=Join-Path $env:TEMP ('andromon-profile-'+[Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null
$exe=Join-Path $work 'andromon-host.exe'
$tests=Join-Path $work 'andromon-host-test.exe'
Copy-Item -LiteralPath $HostExecutable -Destination $exe
Copy-Item -LiteralPath $HostTests -Destination $tests
$saved=@{}
foreach($name in @('ANDROMON_WORKER_EXE','ANDROMON_TEST_HIDDEN','ANDROMON_STREAM_SECONDS','ANDROMON_STREAM_MODE','ANDROMON_TEST_ENCODER')){$saved[$name]=[Environment]::GetEnvironmentVariable($name)}
$env:ANDROMON_WORKER_EXE=$exe
$env:ANDROMON_TEST_HIDDEN='1'
$env:ANDROMON_STREAM_SECONDS=[string]$Seconds
$summaries=@()
try {
    foreach($encoder in $Encoders) {
        foreach($mode in $Modes) {
            $env:ANDROMON_TEST_ENCODER=$encoder
            $env:ANDROMON_STREAM_MODE=if($mode -eq '1920x1080'){$null}else{$mode}
            $name="$encoder-$mode"
            $stdout=Join-Path $work ($name+'.txt')
            $stderr=Join-Path $work ($name+'-err.txt')
            $process=Start-Process -FilePath $tests -ArgumentList 'streams_and_decodes_a_real_vdd_frame','--ignored','--nocapture' -WindowStyle Hidden -PassThru -RedirectStandardOutput $stdout -RedirectStandardError $stderr
            [void]$process.Handle
            $samples=[Collections.Generic.List[object]]::new()
            $watch=[Diagnostics.Stopwatch]::StartNew()
            try {
                while(-not $process.WaitForExit(200)) {
                    if($watch.Elapsed.TotalSeconds -gt $Seconds+40){throw "Profile timed out: $name"}
                    $process.Refresh()
                    if($process.HasExited){break}
                    $children=@(Get-Process -Name andromon-host -ErrorAction SilentlyContinue | Where-Object Path -eq $exe)
                    $childPrivate=($children | Measure-Object PrivateMemorySize64 -Sum).Sum
                    $childWorking=($children | Measure-Object WorkingSet64 -Sum).Sum
                    $samples.Add([pscustomobject]@{Seconds=$watch.Elapsed.TotalSeconds;OwnerPrivate=$process.PrivateMemorySize64;WorkerPrivate=[long]$childPrivate;TotalPrivate=$process.PrivateMemorySize64+[long]$childPrivate;OwnerWorking=$process.WorkingSet64;WorkerWorking=[long]$childWorking;TotalWorking=$process.WorkingSet64+[long]$childWorking})
                }
                $process.WaitForExit()
                $text=Get-Content -LiteralPath $stdout -Raw
                if($process.ExitCode -ne 0){throw "Profile failed: $name`n$text`n$(Get-Content -LiteralPath $stderr -Raw)"}
                if($text -notmatch 'STREAM_RESULT .*fps=([0-9.]+) callback_to_decode_p95_ms=([0-9.]+)'){throw 'Missing stream measurement'}
                $fps=[double]$Matches[1];$latency=[double]$Matches[2]
                $warm=@($samples | Where-Object {$_.Seconds -ge 5 -and $_.Seconds -le $Seconds})
                if($warm.Count -lt 20){throw 'Not enough warm samples'}
                $private=@($warm.TotalPrivate | Sort-Object)
                $working=@($warm.TotalWorking | Sort-Object)
                $summary=[pscustomobject]@{Encoder=$encoder;Mode=$mode;Seconds=$Seconds;Fps=$fps;CallbackToDecodeP95Ms=$latency;PrivateMedian=$private[[int]($private.Count/2)];PrivatePeak=($samples.TotalPrivate | Measure-Object -Maximum).Maximum;WorkingMedian=$working[[int]($working.Count/2)];OwnerPrivateMedian=(@($warm.OwnerPrivate | Sort-Object))[[int]($warm.Count/2)];WorkerPrivateMedian=(@($warm.WorkerPrivate | Sort-Object))[[int]($warm.Count/2)];OwnerCpuSeconds=$process.TotalProcessorTime.TotalSeconds}
                $summaries+=$summary
                $summary | ConvertTo-Json -Compress | Write-Output
                $samples | Export-Csv -LiteralPath (Join-Path $OutputDirectory ($name+'.csv')) -NoTypeInformation
                Copy-Item -LiteralPath $stdout,$stderr -Destination $OutputDirectory
            } finally {if(-not $process.HasExited){Stop-Process -Id $process.Id -Force;$process.WaitForExit()}}
        }
    }
    [pscustomobject]@{HostSha256=(Get-FileHash $exe).Hash;TestsSha256=(Get-FileHash $tests).Hash;IncludesSoftwareDecoder=$true;Samples=$summaries} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $OutputDirectory 'summary.json') -Encoding utf8
} finally {foreach($name in $saved.Keys){[Environment]::SetEnvironmentVariable($name,$saved[$name])}}
