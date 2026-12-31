[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$DriverDirectory,
    [Parameter(Mandatory)][string]$ResultPath,
    [switch]$VerifyOnly,
    [switch]$MigrateLegacy,
    [switch]$ApprovePublisherTrust
)
$ErrorActionPreference = 'Stop'
$addedTrust=@()
$driverReady=$false
$failureCode='INSTALL_FAILED'
trap {
    $failure=$_.Exception.Message
    if (-not $driverReady) {
        foreach($store in $addedTrust) {
            try { Remove-Item -LiteralPath "Cert:\LocalMachine\$store\$publisher" -Force -ErrorAction Stop } catch { Write-Warning 'Could not roll back a newly added publisher certificate.' }
        }
    }
    @{ Succeeded=$false; Code=$failureCode; Error=$failure; Publisher=$publisher; TrustAdded=$addedTrust; TrustRetained=$driverReady } | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    exit 1
}
$DriverDirectory = (Resolve-Path -LiteralPath $DriverDirectory).Path
$publisher = '3C918FC73525AD8B1521B6DB26B71F694277CC49'
$hashes = @{
    'SudoVDA.inf'='ad69ac682756f0cf339b081fac7e6e8159fdf2ca01ca69df8945c7246c286925'
    'SudoVDA.dll'='47ee263cb5de9382c6630a2d7f3dafec4a49419f953beec869ca5dd0c460ff63'
    'sudovda.cat'='2f9189de5604bec9d86f51640cc540639e394d9ad0f8e689129375e95f2d22f8'
    'sudovda.cer'='6accdcd519f6179d967db4eaa20ecf25a732ba30e87f4cffebc768b2c13c9007'
}
foreach ($name in $hashes.Keys) {
    $file = Join-Path $DriverDirectory $name
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $hashes[$name]) { throw "Driver package digest mismatch: $name" }
}
$certificate=Get-PfxCertificate -FilePath (Join-Path $DriverDirectory 'sudovda.cer')
if($certificate.Thumbprint -ne $publisher -or $certificate.Subject -ne $certificate.Issuer) { throw 'Unexpected pinned publisher certificate.' }
if((Get-Date) -lt $certificate.NotBefore -or (Get-Date) -gt $certificate.NotAfter) { throw 'The pinned publisher certificate is outside its validity period.' }
$eku=@($certificate.Extensions | Where-Object {$_.Oid.Value -eq '2.5.29.37'})
if($eku.Count -ne 1 -or $eku[0].EnhancedKeyUsages.Count -ne 1 -or $eku[0].EnhancedKeyUsages[0].Value -ne '1.3.6.1.5.5.7.3.3') { throw 'Publisher certificate must be restricted to code signing.' }
$publisherTrusted=$true
foreach ($name in @('SudoVDA.dll','sudovda.cat')) {
    $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $DriverDirectory $name)
    if ($signature.SignerCertificate.Thumbprint -ne $publisher) { throw "Unexpected driver publisher: $name" }
    if ($signature.Status -ne 'Valid') {
        $publisherTrusted=$false
    }
}
$rootTrusted=Test-Path -LiteralPath "Cert:\LocalMachine\Root\$publisher"
$publisherListed=Test-Path -LiteralPath "Cert:\LocalMachine\TrustedPublisher\$publisher"
$trustRequired=-not($publisherTrusted -and $rootTrusted -and $publisherListed)
# VerifyOnly never changes trust, even if an approval flag was supplied.
# No path in this installer changes Secure Boot, TESTSIGNING or execution policy.
if ($VerifyOnly) {
    @{Succeeded=$true; VerifiedOnly=$true; Publisher=$publisher; PublisherTrusted=(-not $trustRequired); TrustRequired=$trustRequired; RootTrusted=$rootTrusted; PublisherListed=$publisherListed} | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    return
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not ([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Administrator permission is required for driver installation.' }
if ($trustRequired) {
    if(-not $ApprovePublisherTrust) {
        $failureCode='PUBLISHER_APPROVAL_REQUIRED'
        throw 'SudoVDA uses a self-signed code-signing certificate. Explicit publisher-trust approval is required; no certificate has been imported. Re-run Setup and accept the publisher-trust page, or explicitly pass -ApprovePublisherTrust.'
    }
    foreach($store in @('Root','TrustedPublisher')) {
        if(-not (Test-Path -LiteralPath "Cert:\LocalMachine\$store\$publisher")) {
            $addedTrust += $store
            Import-Certificate -FilePath (Join-Path $DriverDirectory 'sudovda.cer') -CertStoreLocation "Cert:\LocalMachine\$store" | Out-Null
        }
    }
    foreach($name in @('SudoVDA.dll','sudovda.cat')) {
        $signature=Get-AuthenticodeSignature -LiteralPath (Join-Path $DriverDirectory $name)
        if($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $publisher) { throw "Windows signature validation failed after publisher approval: $name" }
    }
}
$hardwareId = 'Root\SudoMaker\SudoVDA'
function Switch-LegacyIfRequested {
    if ($MigrateLegacy) {
        $migrationDirectory=Join-Path $env:ProgramData 'Andromon\Driver'
        New-Item -ItemType Directory -Path $migrationDirectory -Force | Out-Null
        & (Join-Path $PSScriptRoot 'switch-hotplug-vdd.ps1') -ResultPath (Join-Path $migrationDirectory 'hotplug-migration-result.json')
    }
}
$existing = @(Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | Where-Object {
    (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue).Data -contains $hardwareId
})
if ($existing.Count -gt 1) { throw 'More than one SudoVDA adapter is present; refusing to replace devices.' }
if ($existing.Count -eq 1) {
    if ($existing[0].Status -ne 'OK') { throw 'Existing SudoVDA adapter is not healthy; it was not restarted.' }
    $driverReady=$true
    Switch-LegacyIfRequested
    @{Succeeded=$true;AlreadyInstalled=$true;InstanceId=$existing[0].InstanceId;RebootRequired=$false;TrustAdded=$addedTrust;Publisher=$publisher} | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    return
}
$testMode = Get-ItemPropertyValue 'HKLM:\SOFTWARE\SudoMaker\SudoVDA' -Name testMode -ErrorAction SilentlyContinue
if ($testMode) { throw 'SudoVDA testMode would create reserved displays. Disable that explicit test configuration before installing.' }
$inf = Join-Path $DriverDirectory 'SudoVDA.inf'
$stage = & pnputil.exe /add-driver $inf 2>&1
if ($LASTEXITCODE -ne 0) { throw "Driver staging failed: $stage" }
if (-not ('AndromonHotplugSetupApi' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class AndromonHotplugSetupApi
{
    private const uint DICD_GENERATE_ID = 1;
    private const uint DIF_REGISTERDEVICE = 0x19;
    private const uint SPDRP_HARDWAREID = 1;
    private static readonly IntPtr InvalidHandleValue = new IntPtr(-1);

    [StructLayout(LayoutKind.Sequential)]
    private struct SP_DEVINFO_DATA
    {
        public int cbSize;
        public Guid ClassGuid;
        public int DevInst;
        public IntPtr Reserved;
    }

    [DllImport("setupapi.dll", EntryPoint = "SetupDiCreateDeviceInfoList", SetLastError = true)]
    private static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid classGuid, IntPtr hwndParent);

    [DllImport("setupapi.dll", EntryPoint = "SetupDiCreateDeviceInfoW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiCreateDeviceInfo(
        IntPtr deviceInfoSet,
        string deviceName,
        ref Guid classGuid,
        string deviceDescription,
        IntPtr hwndParent,
        uint creationFlags,
        ref SP_DEVINFO_DATA deviceInfoData);

    [DllImport("setupapi.dll", EntryPoint = "SetupDiSetDeviceRegistryPropertyW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiSetDeviceRegistryProperty(
        IntPtr deviceInfoSet,
        ref SP_DEVINFO_DATA deviceInfoData,
        uint property,
        byte[] propertyBuffer,
        uint propertyBufferSize);

    [DllImport("setupapi.dll", SetLastError = true)]
    private static extern bool SetupDiCallClassInstaller(
        uint installFunction,
        IntPtr deviceInfoSet,
        ref SP_DEVINFO_DATA deviceInfoData);

    [DllImport("setupapi.dll", SetLastError = true)]
    private static extern bool SetupDiDestroyDeviceInfoList(IntPtr deviceInfoSet);

    [DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool UpdateDriverForPlugAndPlayDevices(
        IntPtr hwndParent,
        string hardwareId,
        string fullInfPath,
        uint installFlags,
        out bool rebootRequired);

    public static bool CreateRootDeviceAndBind(string infPath)
    {
        Guid displayClass = new Guid("4D36E968-E325-11CE-BFC1-08002BE10318");
        IntPtr deviceInfoSet = SetupDiCreateDeviceInfoList(ref displayClass, IntPtr.Zero);
        if (deviceInfoSet == InvalidHandleValue)
            throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiCreateDeviceInfoList failed");

        try
        {
            SP_DEVINFO_DATA device = new SP_DEVINFO_DATA();
            device.cbSize = Marshal.SizeOf(typeof(SP_DEVINFO_DATA));
            if (!SetupDiCreateDeviceInfo(
                deviceInfoSet, "Display", ref displayClass, "Andromon Virtual Display",
                IntPtr.Zero, DICD_GENERATE_ID, ref device))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiCreateDeviceInfo failed");

            byte[] hardwareId = System.Text.Encoding.Unicode.GetBytes("Root\\SudoMaker\\SudoVDA\0\0");
            if (!SetupDiSetDeviceRegistryProperty(
                deviceInfoSet, ref device, SPDRP_HARDWAREID, hardwareId, (uint)hardwareId.Length))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiSetDeviceRegistryProperty failed");

            if (!SetupDiCallClassInstaller(DIF_REGISTERDEVICE, deviceInfoSet, ref device))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiCallClassInstaller(DIF_REGISTERDEVICE) failed");

            bool rebootRequired;
            if (!UpdateDriverForPlugAndPlayDevices(
                IntPtr.Zero, "Root\\SudoMaker\\SudoVDA", infPath, 0, out rebootRequired))
            {
                int error = Marshal.GetLastWin32Error();
                SetupDiCallClassInstaller(0x05, deviceInfoSet, ref device); // DIF_REMOVE: only this newly created node.
                throw new Win32Exception(error, "UpdateDriverForPlugAndPlayDevices failed");
            }
            return rebootRequired;
        }
        finally
        {
            SetupDiDestroyDeviceInfoList(deviceInfoSet);
        }
    }
}
'@
}
$reboot = [AndromonHotplugSetupApi]::CreateRootDeviceAndBind($inf)
$deadline = (Get-Date).AddSeconds(12)
do {
    $device = @(Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | Where-Object {
        (Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue).Data -contains $hardwareId
    })
    if ($device.Count -eq 1 -and $device[0].Status -eq 'OK') { break }
    Start-Sleep -Milliseconds 250
} while ((Get-Date) -lt $deadline)
if ($device.Count -ne 1 -or $device[0].Status -ne 'OK') { throw 'The new SudoVDA adapter did not become ready.' }
$driverReady=$true
Switch-LegacyIfRequested
@{Succeeded=$true;AlreadyInstalled=$false;InstanceId=$device[0].InstanceId;RebootRequired=$reboot;Publisher=$publisher;TrustAdded=$addedTrust} | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
