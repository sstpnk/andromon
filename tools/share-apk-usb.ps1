[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ApkPath,
    [Parameter(Mandatory)][string]$ResultPath,
    [ValidateRange(1,30)][int]$Minutes=15
)
$ErrorActionPreference='Stop'
$address='192.168.42.2'
$peer='192.168.42.129'
$port=44800
$ruleName='Andromon.USB.ApkTransfer'
$report=[ordered]@{State='Starting'; Downloads=0; Url="http://${address}:$port/"}
$listener=$null
try {
    $apk=Get-Item -LiteralPath $ApkPath
    if($apk.Name -notmatch '^Andromon-[0-9.]+\.apk$'){throw 'Expected an Andromon release APK.'}
    $ip=Get-NetIPAddress -IPAddress $address -AddressFamily IPv4
    $identity=Get-CimInstance Win32_NetworkAdapter -Filter "InterfaceIndex=$($ip.InterfaceIndex)"
    if($identity.PNPDeviceID -notmatch '^USB\\VID_17EF&PID_79E4&MI_00\\'){throw 'Unexpected USB interface.'}
    if(Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue){throw 'An APK transfer is already active.'}
    $listener=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Parse($address),$port)
    $listener.Start()
    New-NetFirewallRule -Name $ruleName -DisplayName 'Andromon temporary USB APK transfer' -Program (Get-Process -Id $PID).Path -InterfaceAlias $ip.InterfaceAlias -LocalAddress $address -RemoteAddress $peer -Protocol TCP -LocalPort $port -Direction Inbound -Action Allow -Profile Any | Out-Null
    $report.State='Ready'
    $report.Sha256=(Get-FileHash -LiteralPath $apk.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
    $deadline=[DateTime]::UtcNow.AddMinutes($Minutes)
    while([DateTime]::UtcNow -lt $deadline -and -not(Test-Path -LiteralPath ($ResultPath+'.stop'))) {
        if(-not $listener.Pending()){Start-Sleep -Milliseconds 200;continue}
        $client=$listener.AcceptTcpClient()
        try {
            if($client.Client.RemoteEndPoint.Address.ToString() -ne $peer){continue}
            $stream=$client.GetStream();$stream.ReadTimeout=3000;$stream.WriteTimeout=10000
            $header=[Text.StringBuilder]::new()
            while($header.Length -lt 8192 -and -not $header.ToString().EndsWith("`r`n`r`n")) {
                $byte=$stream.ReadByte();if($byte -lt 0){break};[void]$header.Append([char]$byte)
            }
            $request=$header.ToString().Split("`r`n")[0].Split(' ')
            if($request.Length -lt 2 -or $request[0] -notin @('GET','HEAD')){continue}
            $body=$null
            $isApk=$request[1] -eq ('/'+$apk.Name)
            if($request[1] -eq '/') {
                $body=[Text.Encoding]::UTF8.GetBytes('<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Andromon</title><h1>Andromon</h1><p><a href="/'+$apk.Name+'">Download '+$apk.Name+'</a></p>')
                $type='text/html; charset=utf-8';$length=$body.Length
            } elseif($isApk) {$type='application/vnd.android.package-archive';$length=$apk.Length}
            else {continue}
            $reply="HTTP/1.1 200 OK`r`nContent-Type: $type`r`nContent-Length: $length`r`nConnection: close`r`nCache-Control: no-store`r`n"
            if($isApk){$reply+='Content-Disposition: attachment; filename="'+$apk.Name+'"'+"`r`n"}
            $bytes=[Text.Encoding]::ASCII.GetBytes($reply+"`r`n");$stream.Write($bytes,0,$bytes.Length)
            if($request[0] -eq 'GET') {
                if($body){$stream.Write($body,0,$body.Length)}else{
                    $file=[IO.File]::OpenRead($apk.FullName)
                    try{$file.CopyTo($stream)}finally{$file.Dispose()}
                    $report.Downloads++;$report.State='Downloaded'
                    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
                }
                $stream.Flush()
            }
        } catch [IO.IOException] { } finally {$client.Close()}
    }
    $report.State='Stopped'
} catch {$report.State='Error';$report.Error=$_.Exception.Message}
finally {
    if($listener){$listener.Stop();Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule}
    $report | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
}
