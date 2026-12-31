[CmdletBinding()]
param(
    [string]$NsisArchive,
    [string]$DriverDirectory,
    [string]$HostExecutable,
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
if (-not $NsisArchive) { $NsisArchive = Join-Path $projectRoot 'host\vendor\nsis-3.13.zip' }
if (-not $DriverDirectory) { $DriverDirectory = Join-Path $projectRoot 'host\vendor\sudovda-1.10.9.289' }
if (-not $HostExecutable) { $HostExecutable = Join-Path $projectRoot 'host\target\release\andromon-host.exe' }
$HostExecutable = (Resolve-Path -LiteralPath $HostExecutable).Path
$DriverDirectory = (Resolve-Path -LiteralPath $DriverDirectory).Path
$NsisArchive = (Resolve-Path -LiteralPath $NsisArchive).Path
$versionLine = Get-Content (Join-Path $projectRoot 'host\Cargo.toml') | Where-Object { $_ -match '^version = "(.+)"$' } | Select-Object -First 1
if ($versionLine -notmatch '^version = "(\d+\.\d+\.\d+)"$') { throw 'Cannot determine host version.' }
$version = $Matches[1]
if ((Get-FileHash -LiteralPath $NsisArchive -Algorithm SHA256).Hash -ne 'BA63DFFC4410EE89193E1CB5A41989991BD77C61068DA17E3156D136B7B0B3D8') {
    throw 'NSIS 3.13 archive does not match the SHA-256 published by its official SourceForge project.'
}
$driverHashes = @{
    'sudovda.cat' = '2f9189de5604bec9d86f51640cc540639e394d9ad0f8e689129375e95f2d22f8'
    'SudoVDA.dll' = '47ee263cb5de9382c6630a2d7f3dafec4a49419f953beec869ca5dd0c460ff63'
    'SudoVDA.inf' = 'ad69ac682756f0cf339b081fac7e6e8159fdf2ca01ca69df8945c7246c286925'
    'sudovda.cer' = '6accdcd519f6179d967db4eaa20ecf25a732ba30e87f4cffebc768b2c13c9007'
}
foreach ($file in $driverHashes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $DriverDirectory $file) -Algorithm SHA256).Hash -ne $driverHashes[$file]) { throw "Signed VDD payload mismatch: $file" }
}
foreach ($file in @('sudovda.cat', 'SudoVDA.dll')) {
    if ((Get-AuthenticodeSignature -LiteralPath (Join-Path $DriverDirectory $file)).Status -ne 'Valid') { throw "VDD signature could not be verified: $file" }
}

$work = Join-Path $env:TEMP ('andromon-package-' + [Guid]::NewGuid().ToString('N'))
$stage = Join-Path $work 'stage'
$driverStage = Join-Path $stage 'driver'
New-Item -ItemType Directory -Path $driverStage -Force | Out-Null
Copy-Item -LiteralPath $HostExecutable -Destination (Join-Path $stage 'andromon-host.exe')
Copy-Item -LiteralPath (Join-Path $projectRoot 'LICENSE') -Destination (Join-Path $stage 'LICENSE.txt')
Copy-Item -LiteralPath (Join-Path $projectRoot 'driver\LICENSE.upstream') -Destination (Join-Path $stage 'LICENSE-vdd.txt')
Copy-Item -LiteralPath (Join-Path $projectRoot 'driver\LICENSE.sudovda') -Destination (Join-Path $stage 'LICENSE-sudovda.txt')
foreach ($file in $driverHashes.Keys) { Copy-Item -LiteralPath (Join-Path $DriverDirectory $file) -Destination (Join-Path $driverStage $file) }
foreach ($file in @('install-hotplug-vdd.ps1','switch-hotplug-vdd.ps1','configure-firewall.ps1','display-layout.ps1','configure-usb.ps1')) { Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination (Join-Path $stage $file) }

$notices = [System.Text.StringBuilder]::new()
[void]$notices.AppendLine('Andromon Host third-party notices')
Push-Location (Join-Path $projectRoot 'host')
try {
    $metadataJson = & cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $metadata = $metadataJson | ConvertFrom-Json
} finally { Pop-Location }
$nodes = @{}
foreach ($node in $metadata.resolve.nodes) { $nodes[$node.id] = $node }
$rootPackage = $metadata.packages | Where-Object { $_.name -eq 'andromon-host' } | Select-Object -First 1
$reachable = [System.Collections.Generic.HashSet[string]]::new()
$pending = [System.Collections.Generic.Queue[string]]::new()
$pending.Enqueue($rootPackage.id)
while ($pending.Count -gt 0) {
    $id = $pending.Dequeue()
    if (-not $reachable.Add($id)) { continue }
    foreach ($dependency in $nodes[$id].deps) {
        if ($dependency.dep_kinds | Where-Object { $_.kind -ne 'dev' }) { $pending.Enqueue($dependency.pkg) }
    }
}
foreach ($package in ($metadata.packages | Where-Object { $reachable.Contains($_.id) } | Sort-Object name,version)) {
    if ($package.name -like 'andromon-*') { continue }
    if ($package.license -match '(^|[^A-Z])(AGPL|LGPL|GPL)-') { throw "A dependency requires a license review before packaging: $($package.name) $($package.license)" }
    [void]$notices.AppendLine("`n$($package.name) $($package.version) - $($package.license)")
    $directory = Split-Path -Parent $package.manifest_path
    $licenses = @(Get-ChildItem -LiteralPath $directory -File | Where-Object { $_.Name -match '^(LICENSE|COPYING|NOTICE)([._-]|$)' })
    if ($package.license_file) { $licenses += Get-Item -LiteralPath (Join-Path $directory $package.license_file) }
    foreach ($license in ($licenses | Sort-Object FullName -Unique)) {
        [void]$notices.AppendLine("--- $($license.Name) ---")
        [void]$notices.AppendLine((Get-Content -LiteralPath $license.FullName -Raw))
    }
}
[void]$notices.AppendLine((Get-Content -LiteralPath (Join-Path $projectRoot 'driver\LICENSE.sudovda') -Raw))
[void]$notices.AppendLine("`nTabler Icons - MIT")
[void]$notices.AppendLine((Get-Content -LiteralPath (Join-Path $projectRoot 'assets\icons\tabler\LICENSE') -Raw))
$notices.ToString() | Set-Content -LiteralPath (Join-Path $stage 'THIRD_PARTY_NOTICES.txt') -Encoding utf8

Expand-Archive -LiteralPath $NsisArchive -DestinationPath (Join-Path $work 'nsis')
$compiler = Join-Path $work 'nsis\nsis-3.13\makensis.exe'
$outputDirectory = if ($OutputDirectory) { $OutputDirectory } else { Join-Path $projectRoot 'dist' }
New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null
$setup = Join-Path $outputDirectory "Andromon-Host-$version-Setup.exe"
$portableTest = Join-Path $work 'Andromon-Portable-Test.exe'
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class AndromonPackageErrors { [DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode); }'
[void][AndromonPackageErrors]::SetErrorMode(0x8003)
$icon = Join-Path $projectRoot 'host\app\assets\andromon.ico'
& $compiler '/V2' "/DAPP_ICON=$icon" "/DSTAGE=$stage" "/DVERSION=$version" "/DOUTPUT_FILE=$setup" (Join-Path $PSScriptRoot 'host-installer.nsi')
if ($LASTEXITCODE -ne 0) { throw 'NSIS setup compilation failed.' }
& $compiler '/V2' '/DPORTABLE_TEST' "/DAPP_ICON=$icon" "/DSTAGE=$stage" "/DVERSION=$version" "/DOUTPUT_FILE=$portableTest" (Join-Path $PSScriptRoot 'host-installer.nsi')
if ($LASTEXITCODE -ne 0) { throw 'NSIS portable-test compilation failed.' }
$extracted = Join-Path $work 'extracted'
$process = Start-Process -FilePath $portableTest -ArgumentList '/S','/PORTABLE',('/D=' + $extracted) -WindowStyle Hidden -PassThru
if (-not $process.WaitForExit(30000)) { Stop-Process -Id $process.Id -Force; throw 'Installer payload test timed out.' }
if ($process.ExitCode -ne 0) { throw "Installer payload test failed: $($process.ExitCode)" }
foreach ($relative in (Get-ChildItem -LiteralPath $stage -Recurse -File -Name)) {
    if ((Get-FileHash -LiteralPath (Join-Path $stage $relative) -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath (Join-Path $extracted $relative) -Algorithm SHA256).Hash) { throw "Installer payload mismatch: $relative" }
}
$zip = Join-Path $outputDirectory "Andromon-Host-$version-Portable.zip"
$portableStage = Join-Path $work 'portable'
New-Item -ItemType Directory -Path $portableStage -Force | Out-Null
foreach ($name in @('andromon-host.exe','LICENSE.txt','LICENSE-vdd.txt','LICENSE-sudovda.txt','THIRD_PARTY_NOTICES.txt')) {
    Copy-Item -LiteralPath (Join-Path $stage $name) -Destination (Join-Path $portableStage $name)
}
Compress-Archive -Path (Join-Path $portableStage '*') -DestinationPath $zip -Force
Copy-Item -LiteralPath $HostExecutable -Destination (Join-Path $outputDirectory 'andromon-host.exe') -Force
Get-FileHash -LiteralPath $setup,$zip,(Join-Path $outputDirectory 'andromon-host.exe') -Algorithm SHA256 | ForEach-Object {
    "$($_.Hash.ToLowerInvariant())  $([System.IO.Path]::GetFileName($_.Path))"
} | Set-Content -LiteralPath (Join-Path $outputDirectory 'SHA256SUMS.txt') -Encoding ascii
Write-Output "SETUP=$setup"
Write-Output "PORTABLE=$zip"
Write-Output 'INSTALLER_PAYLOAD_VERIFIED=true'
Write-Output "PACKAGE_LOG_DIRECTORY=$work"
