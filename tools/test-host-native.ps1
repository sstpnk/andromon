[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$HostExecutable,
    [Parameter(Mandatory)][string]$HostTests,
    [Parameter(Mandatory)][string]$DisplayTests,
    [string]$EncoderTests,
    [switch]$OnDemand,
    [ValidateRange(0,3600)][int]$StreamSeconds = 0,
    [ValidateSet('auto','hardware','software')][string]$Encoder = 'auto'
)

$ErrorActionPreference = 'Stop'
if (Get-Process -Name 'andromon-host','andromon-host-test','andromon-display-test' -ErrorAction SilentlyContinue) {
    throw 'Close existing host and test processes before running the native tests.'
}
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class AndromonNativeTestErrors { [DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode); [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int key); }'
[void][AndromonNativeTestErrors]::SetErrorMode(0x8003)
$probeDirectory = Join-Path $env:TEMP ('andromon-native-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $probeDirectory | Out-Null
Copy-Item -LiteralPath $HostExecutable -Destination (Join-Path $probeDirectory 'andromon-host.exe')
Copy-Item -LiteralPath $HostTests -Destination (Join-Path $probeDirectory 'andromon-host-test.exe')
Copy-Item -LiteralPath $DisplayTests -Destination (Join-Path $probeDirectory 'andromon-display-test.exe')
if($EncoderTests){Copy-Item -LiteralPath $EncoderTests -Destination (Join-Path $probeDirectory 'andromon-encode-test.exe')}
$previousWorker = $env:ANDROMON_WORKER_EXE
$previousHidden = $env:ANDROMON_TEST_HIDDEN
$previousDuration = $env:ANDROMON_STREAM_SECONDS
$previousEncoder = $env:ANDROMON_TEST_ENCODER
$env:ANDROMON_TEST_ENCODER = $Encoder
$env:ANDROMON_WORKER_EXE = Join-Path $probeDirectory 'andromon-host.exe'
$env:ANDROMON_TEST_HIDDEN = '1'
if ($StreamSeconds -gt 0) { $env:ANDROMON_STREAM_SECONDS = [string]$StreamSeconds } else { $env:ANDROMON_STREAM_SECONDS = $null }
$script:testNumber = 0
Write-Output "LOG_DIRECTORY=$probeDirectory"
@{
    StreamSeconds = $StreamSeconds
    Binaries = @(Get-FileHash -LiteralPath (Join-Path $probeDirectory 'andromon-host.exe'),(Join-Path $probeDirectory 'andromon-host-test.exe'),(Join-Path $probeDirectory 'andromon-display-test.exe') -Algorithm SHA256 | Select-Object Path,Hash)
} | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $probeDirectory 'run.json') -Encoding utf8

function Invoke-NativeTest([string]$Executable, [string]$TestName, [int]$TimeoutMs = 30000) {
    $script:testNumber++
    $output = Join-Path $probeDirectory ('test-' + $script:testNumber + '.txt')
    $errors = Join-Path $probeDirectory ('test-' + $script:testNumber + '-err.txt')
    $process = Start-Process -FilePath $Executable -ArgumentList $TestName,'--ignored','--nocapture' -WindowStyle Hidden -PassThru -RedirectStandardOutput $output -RedirectStandardError $errors
    try {
        $watch = [Diagnostics.Stopwatch]::StartNew()
        $memorySamples = [Collections.Generic.List[object]]::new()
        $privateBytes = 0L
        $peakPrivateBytes = 0L
        while (-not $process.WaitForExit(173)) {
            if ($watch.ElapsedMilliseconds -gt $TimeoutMs) { throw "Native test timed out: $TestName" }
            $process.Refresh()
            if (-not $process.HasExited -and ($TestName -ne 'streams_and_decodes_a_real_vdd_frame' -or $StreamSeconds -eq 0 -or $watch.Elapsed.TotalSeconds -le $StreamSeconds)) {
                $privateBytes = $process.PrivateMemorySize64
                $peakPrivateBytes = [Math]::Max($peakPrivateBytes, $privateBytes)
                if ($TestName -eq 'streams_and_decodes_a_real_vdd_frame') {
                    $memorySamples.Add([pscustomobject]@{ Seconds=$watch.Elapsed.TotalSeconds; PrivateBytes=$privateBytes })
                }
            }
        }
        $process.WaitForExit()
        $text = Get-Content -LiteralPath $output -Raw
        if ($process.ExitCode -ne 0) {
            Get-Content -LiteralPath $errors | Write-Output
            throw "Native test failed ($($process.ExitCode)): $TestName`n$text"
        }
        if ($TestName -eq 'streams_and_decodes_a_real_vdd_frame' -and $StreamSeconds -ge 20) {
            $memorySamples | Export-Csv -LiteralPath (Join-Path $probeDirectory 'video-memory.csv') -NoTypeInformation
            # Compare retained memory across complete windows, not a transient allocation inside one frame.
            $baseline = ($memorySamples | Where-Object { $_.Seconds -ge 10 -and $_.Seconds -lt 15 } | Measure-Object PrivateBytes -Minimum).Minimum
            $final = ($memorySamples | Where-Object { $_.Seconds -ge ($StreamSeconds-5) } | Measure-Object PrivateBytes -Minimum).Minimum
            if ($null -eq $baseline -or $null -eq $final) { throw 'Video memory sampling did not cover both windows.' }
            $growth = $final - $baseline
            Write-Output "VIDEO_PRIVATE_MEMORY baseline_floor=$baseline final_floor=$final peak=$peakPrivateBytes growth=$growth"
            if ($growth -gt 10MB) { throw "Retained video memory grew above 10 MiB after warmup: baseline=$baseline final=$final peak=$peakPrivateBytes growth=$growth" }
        }
        if ($TestName -eq 'streams_and_decodes_a_real_vdd_frame') {
            Write-Output "VIDEO_CPU_SECONDS=$($process.TotalProcessorTime.TotalSeconds) WALL_SECONDS=$($watch.Elapsed.TotalSeconds) ENCODER=$Encoder"
        }
        return $text
    } finally {
        if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force; $process.WaitForExit() }
    }
}

function Get-ActivePaths {
    $inventory = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-display-test.exe') 'prints_display_paths'
    @($inventory -split '\r?\n' | Where-Object { $_ -match '^DisplayPath .*active: true' } | Sort-Object)
}

$before = $null
try {
    $before = @(Get-ActivePaths)
    if ($before.Count -eq 0) { throw 'No active display paths were reported.' }
    if ($OnDemand) {
        $hotplug=Invoke-NativeTest (Join-Path $probeDirectory 'andromon-display-test.exe') 'native_zero_one_two_one_zero_preserves_other_targets' 45000
        if ($hotplug -notmatch 'HOTPLUG_0_1_2_1_0_AND_OTHER_TARGET_PRESERVED=passed') { throw 'On-demand test did not report success.' }
        Write-Output $hotplug
        Write-Output (Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'reconcile_preserves_leased_displays' 45000)
    }
    $stream = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'streams_and_decodes_a_real_vdd_frame' ([Math]::Max(40000, ($StreamSeconds + 30) * 1000))
    Write-Output $stream
    $protocol = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'full_host_protocol_and_mode_changes' 210000
    Write-Output $protocol
    if($EncoderTests){
        Write-Output (Invoke-NativeTest (Join-Path $probeDirectory 'andromon-encode-test.exe') 'hardware_h264_encodes_and_decodes')
        Write-Output (Invoke-NativeTest (Join-Path $probeDirectory 'andromon-encode-test.exe') 'hardware_failure_recovers_with_software_idr')
    }
    $logging = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'diagnostic_logging_toggle_preserves_active_sessions' 60000
    Write-Output $logging
    $ui = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'creates_and_closes_the_window'
    Write-Output $ui
    $diagnostic = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'self_test_button_restores_the_original_displays'
    Write-Output $diagnostic
    $tray = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'tray_restores_and_hides_the_window'
    Write-Output $tray
    $management = Invoke-NativeTest (Join-Path $probeDirectory 'andromon-host-test.exe') 'revokes_the_device_selected_in_the_window'
    Write-Output $management
    $ownerOutput = Join-Path $probeDirectory 'crash-owner.txt'
    $ownerErrors = Join-Path $probeDirectory 'crash-owner-err.txt'
    if ([AndromonNativeTestErrors]::GetAsyncKeyState(0x87) -lt 0) { throw 'F24 is already pressed; refusing to run the key-release test.' }
    $owner = Start-Process -FilePath (Join-Path $probeDirectory 'andromon-host-test.exe') -ArgumentList 'owns_display_until_forced_termination','--ignored','--nocapture' -WindowStyle Hidden -PassThru -RedirectStandardOutput $ownerOutput -RedirectStandardError $ownerErrors
    $workerProcess = $null
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(20)
        $workerProcessId = $null
        do {
            if ($owner.HasExited) { throw 'Crash-test owner exited before it became ready.' }
            $content = Get-Content -LiteralPath $ownerOutput -Raw -ErrorAction SilentlyContinue
            if ($content -match 'CRASH_PROBE_READY worker_pid=(\d+)') { $workerProcessId = [int]$Matches[1] }
            if (-not $workerProcessId) { Start-Sleep -Milliseconds 50 }
        } while (-not $workerProcessId -and [DateTime]::UtcNow -lt $deadline)
        if (-not $workerProcessId) { throw 'Crash-test owner did not become ready.' }
        $workerProcess = Get-Process -Id $workerProcessId -ErrorAction Stop
        if ($workerProcess.Path -ne $env:ANDROMON_WORKER_EXE) { throw 'Crash-test worker path does not match the test executable.' }
        [void]$workerProcess.Handle
        if ([AndromonNativeTestErrors]::GetAsyncKeyState(0x87) -ge 0) { throw 'The worker did not press the test key F24.' }
        Stop-Process -Id $owner.Id -Force
        $owner.WaitForExit()
        if (-not $workerProcess.WaitForExit(10000)) { throw 'Worker did not clean up after the owner was forcibly terminated.' }
        $workerProcess.WaitForExit()
        if ($workerProcess.ExitCode -ne 0) {
            Get-Content -LiteralPath $ownerErrors | Write-Output
            throw "Worker cleanup failed: $($workerProcess.ExitCode)"
        }
        Write-Output 'HOST_CRASH_CLEANUP=passed'
        if ([AndromonNativeTestErrors]::GetAsyncKeyState(0x87) -lt 0) { throw 'The worker did not release F24 after the owner crashed.' }
        Write-Output 'CRASH_KEY_RELEASE=passed'
    } finally {
        if (-not $owner.HasExited) { Stop-Process -Id $owner.Id -Force; $owner.WaitForExit() }
        if ($null -ne $workerProcess -and -not $workerProcess.HasExited -and -not $workerProcess.WaitForExit(10000)) {
            Stop-Process -Id $workerProcess.Id -Force
            $workerProcess.WaitForExit()
        }
    }
    $deadline=[DateTime]::UtcNow.AddSeconds(10)
    do {
        $after = @(Get-ActivePaths)
        if (-not (Compare-Object $before $after)) { break }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    if (Compare-Object $before $after) { throw 'The original display topology was not restored.' }
    Write-Output 'DISPLAY_TOPOLOGY_RESTORED=true'
    Write-Output "LOG_DIRECTORY=$probeDirectory"
} catch {
    # Never detach a monitor that was active before this test run.
    if ($null -ne $before -and -not ($before -match 'DISPLAY#MTT1337#')) {
        Invoke-NativeTest (Join-Path $probeDirectory 'andromon-display-test.exe') 'detach_test_vdd_after_interrupted_probe' | Write-Output
    }
    throw
} finally {
    $env:ANDROMON_WORKER_EXE = $previousWorker
    $env:ANDROMON_TEST_HIDDEN = $previousHidden
    $env:ANDROMON_STREAM_SECONDS = $previousDuration
    $env:ANDROMON_TEST_ENCODER = $previousEncoder
}
