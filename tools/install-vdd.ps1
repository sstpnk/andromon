[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateScript({ Test-Path -LiteralPath $_ -PathType Container })]
    [string]$DriverDirectory,
    [string]$ResultPath = (Join-Path $DriverDirectory 'andromon-install-result.json')
)

$ErrorActionPreference = 'Stop'
$DriverDirectory = (Resolve-Path -LiteralPath $DriverDirectory).Path

trap {
    [pscustomobject]@{
        Succeeded = $false
        Error = $_.Exception.Message
    } | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    exit 1
}

function Test-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-Administrator)) {
    throw 'Administrator privileges are required to install the VDD root device.'
}

$infPath = Join-Path $DriverDirectory 'MttVDD.inf'
$catalogPath = Join-Path $DriverDirectory 'MttVDD.cat'
$driverPath = Join-Path $DriverDirectory 'MttVDD.dll'
foreach ($path in @($infPath, $catalogPath, $driverPath)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Required VDD package file is missing: $path"
    }
}
foreach ($path in @($catalogPath,$driverPath)) {
    $signature = Get-AuthenticodeSignature -LiteralPath $path
    if ($signature.Status -ne 'Valid') { throw "Windows could not verify the VDD signature: $path ($($signature.Status))" }
}

$existingDevice = Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | Where-Object {
    $hardware = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue
    $hardware.Data -contains 'Root\MttVDD'
} | Select-Object -First 1
if ($existingDevice) {
    if ($existingDevice.Status -ne 'OK') { throw "The existing VDD device is not healthy: $($existingDevice.InstanceId), status $($existingDevice.Status)" }
    & (Join-Path $PSScriptRoot 'configure-tablet-modes.ps1') -TemplatePath (Join-Path $DriverDirectory 'vdd_settings.xml') -Restart -OnlyIfNeeded -ResultPath (Join-Path (Split-Path -Parent $ResultPath) 'tablet-modes-result.json')
    [pscustomobject]@{
        Succeeded = $true
        AlreadyInstalled = $true
        DriverDirectory = $DriverDirectory
        HardwareId = 'Root\MttVDD'
        RebootRequired = $false
    } | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    return
}

$settingsKey = 'HKLM:\SOFTWARE\MikeTheTech\VirtualDisplayDriver'
$settingsProperties = Get-ItemProperty -LiteralPath $settingsKey -ErrorAction SilentlyContinue
$settingsProperty = if ($settingsProperties) { $settingsProperties.PSObject.Properties['VDDPATH'] }
$settingsDirectory = if ($settingsProperty) { $settingsProperty.Value }
if (-not $settingsDirectory -or -not (Test-Path -LiteralPath $settingsDirectory -PathType Container)) {
    $settingsDirectory = Join-Path $env:ProgramData 'Andromon\VDD'
    New-Item -ItemType Directory -Path $settingsDirectory -Force | Out-Null
    New-Item -Path $settingsKey -Force | Out-Null
    Set-ItemProperty -Path $settingsKey -Name VDDPATH -Value $settingsDirectory
}
$settingsFile = Join-Path $settingsDirectory 'vdd_settings.xml'
if (-not (Test-Path -LiteralPath $settingsFile)) {
    Copy-Item -LiteralPath (Join-Path $DriverDirectory 'vdd_settings.xml') -Destination $settingsFile
}
& (Join-Path $PSScriptRoot 'configure-tablet-modes.ps1') -SettingsPath $settingsFile -TemplatePath (Join-Path $DriverDirectory 'vdd_settings.xml') -ResultPath (Join-Path $settingsDirectory 'tablet-modes-result.json')
$packageResult = & pnputil.exe /add-driver $infPath 2>&1
if ($LASTEXITCODE -ne 0) {
    throw "pnputil could not stage MttVDD.inf:`n$($packageResult -join [Environment]::NewLine)"
}

if (-not ('AndromonVddSetupApi' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class AndromonVddSetupApi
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

            byte[] hardwareId = System.Text.Encoding.Unicode.GetBytes("Root\\MttVDD\0\0");
            if (!SetupDiSetDeviceRegistryProperty(
                deviceInfoSet, ref device, SPDRP_HARDWAREID, hardwareId, (uint)hardwareId.Length))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiSetDeviceRegistryProperty failed");

            if (!SetupDiCallClassInstaller(DIF_REGISTERDEVICE, deviceInfoSet, ref device))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "SetupDiCallClassInstaller(DIF_REGISTERDEVICE) failed");

            bool rebootRequired;
            if (!UpdateDriverForPlugAndPlayDevices(
                IntPtr.Zero, "Root\\MttVDD", infPath, 0, out rebootRequired))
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

& (Join-Path $PSScriptRoot 'display-layout.ps1')
if ([AndromonVddModeGuard]::HasActiveVdd()) { throw 'An existing VDD display is active; refusing to replace its layout.' }
[AndromonVddModeGuard]::CaptureLayout()
try { $rebootRequired = [AndromonVddSetupApi]::CreateRootDeviceAndBind($infPath) }
finally { [AndromonVddModeGuard]::RestoreLayout() }
if (-not $rebootRequired) {
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        $healthy = Get-PnpDevice -Class Display -PresentOnly -ErrorAction SilentlyContinue | Where-Object {
            $hardware = Get-PnpDeviceProperty -InstanceId $_.InstanceId -KeyName 'DEVPKEY_Device_HardwareIds' -ErrorAction SilentlyContinue
            $_.Status -eq 'OK' -and $hardware.Data -contains 'Root\MttVDD'
        }
        if ($healthy) { break }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    if (-not $healthy) { throw 'Windows installed the VDD package, but the display device did not become healthy.' }
}
[pscustomobject]@{
    Succeeded = $true
    AlreadyInstalled = $false
    DriverDirectory = $DriverDirectory
    HardwareId = 'Root\MttVDD'
    RebootRequired = $rebootRequired
} | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
if ($rebootRequired) { exit 3010 }
