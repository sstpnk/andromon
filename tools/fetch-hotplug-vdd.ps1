[CmdletBinding()]
param([string]$DestinationDirectory, [string]$SevenZip)
$ErrorActionPreference='Stop'
$vendor = if ($DestinationDirectory) { $DestinationDirectory } else { Join-Path (Split-Path -Parent $PSScriptRoot) 'host\vendor' }
New-Item -ItemType Directory -Path $vendor -Force | Out-Null
$archive = Join-Path $vendor 'Apollo-0.4.6.exe'
$expected = '42B2AEFAACB3474511517A56B96EE9F0517F30AC38B5DD2FDA9FD5B478F5021A'
if (-not (Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest 'https://github.com/ClassicOldSong/Apollo/releases/download/v0.4.6/Apollo-0.4.6.exe' -OutFile $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) { throw 'Official Apollo package checksum mismatch.' }
if (-not $SevenZip) {
    $command = Get-Command 7z.exe -ErrorAction SilentlyContinue
    $SevenZip = if ($command) { $command.Source } else { Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
}
if (-not (Test-Path -LiteralPath $SevenZip)) { throw '7-Zip is required to extract the driver without running the Apollo installer.' }
$target = Join-Path $vendor 'sudovda-1.10.9.289'
New-Item -ItemType Directory -Path $target -Force | Out-Null
# Extract data only. Do not run Apollo, its installer or its install.bat.
& $SevenZip e $archive ('-o'+$target) '*SudoVDA.dll' '*SudoVDA.inf' '*sudovda.cat' '*sudovda.cer' '-r' '-y'
if ($LASTEXITCODE -ne 0) { throw 'Could not extract SudoVDA.' }
& (Join-Path $PSScriptRoot 'install-hotplug-vdd.ps1') -DriverDirectory $target -ResultPath (Join-Path $target 'package-verified.json') -VerifyOnly
if (-not $?) { throw 'Driver package verification failed.' }
Write-Output "HOTPLUG_DRIVER=$target"
