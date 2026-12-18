[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$vendor = Join-Path (Split-Path -Parent $PSScriptRoot) 'host\vendor'
New-Item -ItemType Directory -Path $vendor -Force | Out-Null
$downloads = @(
    @{Name='nasm-3.02-win64.zip'; Url='https://www.nasm.us/pub/nasm/releasebuilds/3.02/win64/nasm-3.02-win64.zip'; Hash='161D0BFAFF53C2F9E9F3E69FD0672323EBABAFD1268976A5CEC11BE92A19AEE7'},
    @{Name='nsis-3.13.zip'; Url='https://cytranet.dl.sourceforge.net/project/nsis/NSIS%203/3.13/nsis-3.13.zip'; Hash='BA63DFFC4410EE89193E1CB5A41989991BD77C61068DA17E3156D136B7B0B3D8'},
    @{Name='VirtualDisplayDriver-x64.Driver.Only-26.12.3.zip'; Url='https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/VirtualDisplayDriver-x64.Driver.Only.zip'; Hash='9238068C6288E05445381E7BFB111D71E1A554D44F5F9293D5156D181C83C066'}
)
foreach ($download in $downloads) {
    $target = Join-Path $vendor $download.Name
    if (-not (Test-Path -LiteralPath $target)) {
        $temporary = $target + '.download'
        Invoke-WebRequest -Uri $download.Url -OutFile $temporary
        if ((Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash -ne $download.Hash) { throw "Download checksum mismatch: $($download.Name)" }
        Move-Item -LiteralPath $temporary -Destination $target
    }
    if ((Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $download.Hash) { throw "Cached dependency checksum mismatch: $($download.Name)" }
}
$driver = Join-Path $vendor 'vdd-26.12.3-x64'
if (-not (Test-Path -LiteralPath $driver)) {
    Expand-Archive -LiteralPath (Join-Path $vendor 'VirtualDisplayDriver-x64.Driver.Only-26.12.3.zip') -DestinationPath $driver
}
Write-Output 'HOST_DEPENDENCIES_VERIFIED=true'
