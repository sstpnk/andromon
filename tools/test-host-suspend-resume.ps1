[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][int]$HostProcessId,
    [Parameter(Mandatory)][string]$LocalAddress,
    [Parameter(Mandatory)][string]$PeerAddress,
    [Parameter(Mandatory)][string]$ResultPath,
    [ValidateRange(15,60)][int]$SleepSeconds=20,
    [switch]$VerifyOnly
)
$ErrorActionPreference='Stop'
$report=[ordered]@{Succeeded=$false;State='Preparing';VerifyOnly=[bool]$VerifyOnly}
$timer=[IntPtr]::Zero
function Channels {
    @(Get-NetTCPConnection -OwningProcess $HostProcessId -State Established -ErrorAction SilentlyContinue |
        Where-Object {$_.LocalAddress -eq $LocalAddress -and $_.RemoteAddress -eq $PeerAddress -and $_.LocalPort -in 44777,44778} |
        Sort-Object LocalPort | Select-Object LocalPort,RemotePort)
}
function Save-Report { $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $ResultPath -Encoding UTF8 }
try {
    if((Get-Process -Id $HostProcessId).Path -ne (Resolve-Path -LiteralPath $ExecutablePath).Path){throw 'Unexpected host process.'}
    $before=@(Channels)
    if($before.Count -ne 2){throw 'A connected paired tablet with video is required.'}
    $report.Before=$before
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class AndromonSuspendProbe {
    [StructLayout(LayoutKind.Sequential)] struct Luid {public uint Low;public int High;}
    [StructLayout(LayoutKind.Sequential)] struct TokenPrivilege {public uint Count;public Luid Luid;public uint Attributes;}
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32.dll",SetLastError=true)] static extern bool OpenProcessToken(IntPtr process,uint access,out IntPtr token);
    [DllImport("advapi32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool LookupPrivilegeValue(string system,string name,out Luid luid);
    [DllImport("advapi32.dll",SetLastError=true)] static extern bool AdjustTokenPrivileges(IntPtr token,bool disable,ref TokenPrivilege state,uint length,IntPtr previous,IntPtr returned);
    [DllImport("powrprof.dll",SetLastError=true)][return:MarshalAs(UnmanagedType.U1)] static extern bool GetPwrCapabilities([Out] byte[] capabilities);
    [DllImport("powrprof.dll",SetLastError=true)][return:MarshalAs(UnmanagedType.U1)] public static extern bool SetSuspendState([MarshalAs(UnmanagedType.U1)] bool hibernate,[MarshalAs(UnmanagedType.U1)] bool force,[MarshalAs(UnmanagedType.U1)] bool disableWake);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] public static extern IntPtr CreateWaitableTimer(IntPtr attributes,bool manual,string name);
    [DllImport("kernel32.dll",SetLastError=true)] public static extern bool SetWaitableTimer(IntPtr timer,ref long due,int period,IntPtr callback,IntPtr argument,bool resume);
    [DllImport("kernel32.dll",SetLastError=true)] public static extern bool CancelWaitableTimer(IntPtr timer);
    [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr handle);
    public static bool SupportsS3(){byte[] data=new byte[128];if(!GetPwrCapabilities(data))throw new Win32Exception(Marshal.GetLastWin32Error());return data[5]!=0;}
    public static void EnableSuspendPrivilege(){
        IntPtr token;if(!OpenProcessToken(GetCurrentProcess(),0x28,out token))throw new Win32Exception(Marshal.GetLastWin32Error());
        try {Luid luid;if(!LookupPrivilegeValue(null,"SeShutdownPrivilege",out luid))throw new Win32Exception(Marshal.GetLastWin32Error());
            TokenPrivilege value=new TokenPrivilege{Count=1,Luid=luid,Attributes=2};
            if(!AdjustTokenPrivileges(token,false,ref value,0,IntPtr.Zero,IntPtr.Zero))throw new Win32Exception(Marshal.GetLastWin32Error());
            int error=Marshal.GetLastWin32Error();if(error!=0)throw new Win32Exception(error);
        } finally {CloseHandle(token);}
    }
}
'@
    if(-not [AndromonSuspendProbe]::SupportsS3()){throw 'This PC does not advertise S3 sleep support.'}
    $report.S3Supported=$true
    if($VerifyOnly){$report.Succeeded=$true;$report.State='Verified';return}
    $principal=[Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if(-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){throw 'UAC is required to arm and test wake-up.'}
    [AndromonSuspendProbe]::EnableSuspendPrivilege()
    $timer=[AndromonSuspendProbe]::CreateWaitableTimer([IntPtr]::Zero,$true,$null)
    if($timer -eq [IntPtr]::Zero){throw 'Could not create the wake timer.'}
    $wakeAt=[DateTime]::UtcNow.AddSeconds($SleepSeconds)
    $due=$wakeAt.ToFileTimeUtc()
    if(-not [AndromonSuspendProbe]::SetWaitableTimer($timer,[ref]$due,0,[IntPtr]::Zero,[IntPtr]::Zero,$true)){throw 'Could not arm the wake timer; sleep was not requested.'}
    $report.WakeTimerUtc=$wakeAt.ToString('o')
    $report.State='EnteringS3';Save-Report
    $started=Get-Date
    if(-not [AndromonSuspendProbe]::SetSuspendState($false,$false,$false)){throw 'Windows rejected the non-forced sleep request.'}
    $resumed=Get-Date
    $report.ElapsedSeconds=($resumed-$started).TotalSeconds
    $report.State='Resumed';Save-Report
    $deadline=[DateTime]::UtcNow.AddSeconds(60)
    $stable=$null;$previous=''
    do {
        Start-Sleep -Milliseconds 500
        $channels=@(Channels)
        $identity=ConvertTo-Json -InputObject $channels -Compress
        if($channels.Count -eq 2) {
            if($identity -ne $previous -or -not $stable){$stable=[DateTime]::UtcNow}
            if(([DateTime]::UtcNow-$stable).TotalSeconds -ge 3){$report.ClientRestored=$true;break}
        } else {$stable=$null}
        $previous=$identity
    } while([DateTime]::UtcNow -lt $deadline)
    $events=@(Get-WinEvent -FilterHashtable @{LogName='System';ProviderName='Microsoft-Windows-Kernel-Power';Id=42;StartTime=$started.AddSeconds(-1)} -ErrorAction SilentlyContinue)
    $report.SuspendEvents=@($events | Select-Object Id,TimeCreated)
    $report.After=$channels
    $report.LastWake=(& powercfg.exe /lastwake | Out-String).Trim()
    $report.HostSurvived=((Get-Process -Id $HostProcessId -ErrorAction Stop).Path -eq (Resolve-Path -LiteralPath $ExecutablePath).Path)
    if(-not $events.Count -or $report.ElapsedSeconds -lt 5){throw 'A real S3 interval was not confirmed by the Windows event log.'}
    if(-not $report.ClientRestored){throw 'Paired tablet video did not reconnect within 60 seconds after resume/unlock.'}
    $report.Succeeded=$true;$report.State='Passed'
} catch {
    $report.State='Failed';$report.Error=$_.Exception.Message
} finally {
    if($timer -ne [IntPtr]::Zero){[void][AndromonSuspendProbe]::CancelWaitableTimer($timer);[void][AndromonSuspendProbe]::CloseHandle($timer)}
    Save-Report
}
if(-not $report.Succeeded){exit 1}
