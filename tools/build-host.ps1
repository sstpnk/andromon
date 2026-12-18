[CmdletBinding()]
param(
    [ValidateSet('Debug','Release')][string]$Configuration = 'Release',
    [switch]$Verify,
    [switch]$ReleaseTests,
    [switch]$Package,
    [string]$VsDevCmd
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$hostDirectory = Join-Path $projectRoot 'host'
if (-not $VsDevCmd) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vsPath = if (Test-Path -LiteralPath $vswhere) { & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
    if (-not $vsPath) { throw 'Visual Studio installation was not reported by vswhere; pass -VsDevCmd with the path to VsDevCmd.bat.' }
    $VsDevCmd = Join-Path $vsPath 'Common7\Tools\VsDevCmd.bat'
}
if (-not (Test-Path -LiteralPath $VsDevCmd -PathType Leaf)) { throw 'VsDevCmd.bat was not found.' }
$nasmArchive = Join-Path $hostDirectory 'vendor\nasm-3.02-win64.zip'
if (-not (Test-Path -LiteralPath $nasmArchive)) { throw 'Download NASM 3.02 win64 from https://www.nasm.us/pub/nasm/releasebuilds/3.02/win64/ into host/vendor/nasm-3.02-win64.zip.' }
if ((Get-FileHash -LiteralPath $nasmArchive -Algorithm SHA256).Hash -ne '161D0BFAFF53C2F9E9F3E69FD0672323EBABAFD1268976A5CEC11BE92A19AEE7') { throw 'NASM archive checksum mismatch.' }
$nasmDirectory = Join-Path $env:TEMP ('andromon-nasm-' + [Guid]::NewGuid().ToString('N'))
Expand-Archive -LiteralPath $nasmArchive -DestinationPath $nasmDirectory
$previousPath = $env:PATH
$previousNoAsm = $env:OPENH264_NO_ASM
$previousDebug = $env:CARGO_PROFILE_DEV_DEBUG
$previousJobs = $env:CARGO_BUILD_JOBS
$previousTemp = $env:TEMP
$previousTmp = $env:TMP
$buildTemp = Join-Path $hostDirectory 'target\build-temp'
New-Item -ItemType Directory -Path $buildTemp -Force | Out-Null
$env:TEMP = $buildTemp
$env:TMP = $buildTemp
$env:PATH = (Join-Path $nasmDirectory 'nasm-3.02') + ';' + $env:PATH
$env:OPENH264_NO_ASM = $null
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_BUILD_JOBS = '2'
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class AndromonBuildErrors { [DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode); }'
[void][AndromonBuildErrors]::SetErrorMode(0x8003)

function Invoke-Cargo([string[]]$CargoArguments) {
    $command = '"' + $vsDevCmd + '" -arch=x64 -host_arch=x64 >nul && cargo ' + ($CargoArguments -join ' ')
    & cmd.exe /d /c $command
    if ($LASTEXITCODE -ne 0) { throw "cargo failed: $($CargoArguments -join ' ')" }
}

Push-Location $hostDirectory
try {
    if ($Verify) {
        Invoke-Cargo -CargoArguments @('fmt','--','--check')
        Invoke-Cargo -CargoArguments @('test','--workspace','--locked')
        Invoke-Cargo -CargoArguments @('clippy','--workspace','--all-targets','--locked','--','-D','warnings')
    }
    $build = @('build','--locked','-p','andromon-host')
    if ($Configuration -eq 'Release') { $build += '--release' }
    Invoke-Cargo -CargoArguments $build
    if ($ReleaseTests) { Invoke-Cargo -CargoArguments @('test','--release','--no-run','--locked','-p','andromon-host','-p','andromon-display','-p','andromon-encode') }
    if ($Package) {
        if ($Configuration -ne 'Release') { throw 'Packaging requires a release build.' }
        $env:TEMP = $previousTemp
        $env:TMP = $previousTmp
        & (Join-Path $PSScriptRoot 'package-host.ps1')
    }
} finally {
    Pop-Location
    $env:PATH = $previousPath
    $env:OPENH264_NO_ASM = $previousNoAsm
    $env:CARGO_PROFILE_DEV_DEBUG = $previousDebug
    $env:CARGO_BUILD_JOBS = $previousJobs
    $env:TEMP = $previousTemp
    $env:TMP = $previousTmp
}
