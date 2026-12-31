[CmdletBinding()]
param([switch]$Verify, [switch]$Offline)
$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$androidDirectory = Join-Path $projectRoot 'android'
$signingDirectory = Join-Path $androidDirectory 'signing'
$passwordFile = Join-Path $signingDirectory 'release-password.key'
$keystore = Join-Path $signingDirectory 'release.jks'
New-Item -ItemType Directory -Path $signingDirectory -Force | Out-Null
if (-not (Test-Path -LiteralPath $passwordFile)) {
    if (Test-Path -LiteralPath $keystore) { throw 'Signing password is missing for the existing key.' }
    $random = [byte[]]::new(32)
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($random)
    [IO.File]::WriteAllText($passwordFile, [Convert]::ToBase64String($random))
}
$previousPassword = $env:ANDROMON_KEYSTORE_PASSWORD
$env:ANDROMON_KEYSTORE_PASSWORD = [IO.File]::ReadAllText($passwordFile).Trim()
Push-Location $androidDirectory
try {
    if (-not (Test-Path -LiteralPath $keystore)) {
        & keytool -genkeypair -keystore $keystore -alias andromon -storepass:env ANDROMON_KEYSTORE_PASSWORD -keypass:env ANDROMON_KEYSTORE_PASSWORD -keyalg RSA -keysize 3072 -validity 10000 -dname 'CN=Andromon Android Release' -noprompt
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the release signing key.' }
    }
    $gradleArguments = @('--no-daemon','--console=plain')
    if ($Offline) { $gradleArguments += '--offline' }
    if ($Verify) { $gradleArguments += @(':core:testReleaseUnitTest',':app:testReleaseUnitTest',':core:lintRelease',':app:lintRelease') }
    $gradleArguments += ':app:assembleRelease'
    & .\gradlew.bat @gradleArguments
    if ($LASTEXITCODE -ne 0) { throw 'Android release build failed.' }
    $output = Join-Path $projectRoot 'dist'
    New-Item -ItemType Directory -Path $output -Force | Out-Null
    $metadata = Get-Content app\build\outputs\apk\release\output-metadata.json -Raw | ConvertFrom-Json
    $version = $metadata.elements[0].versionName
    $apk = Join-Path $output "Andromon-$version.apk"
    Copy-Item -LiteralPath app\build\outputs\apk\release\app-release.apk -Destination $apk
    $sdkDirectory = Split-Path -Parent (Split-Path -Parent (Get-Command adb -ErrorAction Stop).Source)
    $apkSigner = Join-Path $sdkDirectory 'build-tools\35.0.0\apksigner.bat'
    & $apkSigner verify --verbose --print-certs $apk *> apk-signature.log
    if ($LASTEXITCODE -ne 0) { throw 'APK signature verification failed.' }
    Get-Content apk-signature.log | Select-String 'Verified using v[12] scheme|Signer #1 certificate SHA-256'
    $hash = (Get-FileHash -LiteralPath $apk -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  Andromon-$version.apk" | Set-Content -LiteralPath ($apk + '.sha256') -Encoding ascii
    Write-Output "APK=$apk"
    Get-FileHash -LiteralPath $apk -Algorithm SHA256
} finally {
    Pop-Location
    $env:ANDROMON_KEYSTORE_PASSWORD = $previousPassword
}
