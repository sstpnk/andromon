[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExecutablePath,
    [Parameter(Mandatory)][string]$ResultPath,
    [switch]$Remove,
    [string]$StatePath = (Join-Path $env:ProgramData 'Andromon\usb-network.json')
)
$ErrorActionPreference = 'Stop'
$ruleNames = @('Andromon.USB.TCP','Andromon.USB.UDP')
$result = [ordered]@{ Success = $false; Message = ''; Address = $null }
$createdAddress = $false
$adapter = $null
$originalDhcp = $null
try {
    $saved = if (Test-Path -LiteralPath $statePath) { Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json } else { $null }
    # Keep restoration records for previous USB ports. Moving a tablet to another
    # port can change its PNP instance; that must not prevent configuring it again.
    $records = if ($saved -and $saved.Networks) { @($saved.Networks) } elseif ($saved) { @($saved) } else { @() }
    if ($Remove) {
        $pending = @()
        foreach ($record in $records) {
            if (-not $record.CreatedAddress) { continue }
            $identity = Get-CimInstance Win32_NetworkAdapter | Where-Object { $_.PNPDeviceID -eq $record.DeviceId }
            if (-not $identity) { $pending += $record; continue }
            $current = @(Get-NetIPAddress -InterfaceIndex $identity.InterfaceIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue)
            if ($current | Where-Object { $_.IPAddress -ne $record.Address -and $_.IPAddress -notlike '169.254.*' }) {
                $pending += $record
                continue
            }
            $current | Where-Object IPAddress -eq $record.Address | Remove-NetIPAddress -Confirm:$false
            Set-NetIPInterface -InterfaceIndex $identity.InterfaceIndex -AddressFamily IPv4 -Dhcp $record.OriginalDhcp
        }
        foreach ($name in $ruleNames) { Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule }
        if ($pending.Count -gt 0) {
            @{ Address=$pending[0].Address; Networks=@($pending) } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $statePath -Encoding utf8
            $result.Message = 'USB-правила отключены. Запись восстановления прежнего адаптера сохранена: он отсутствует или его параметры изменены вручную. Wi-Fi можно использовать сейчас.'
        } else {
            if (Test-Path -LiteralPath $statePath) { Remove-Item -LiteralPath $statePath }
            $result.Message = 'Настройка USB отменена. Исходные параметры USB-адаптера восстановлены.'
        }
        $result.Success = $true
    } else {
        $executable = (Resolve-Path -LiteralPath $ExecutablePath).Path
        if ((Get-Item -LiteralPath $executable).VersionInfo.ProductName -ne 'Andromon Host') { throw 'Не найден исполняемый файл Andromon Host.' }
        $identities = @(Get-CimInstance Win32_NetworkAdapter | Where-Object { $_.PNPDeviceID -like 'USB\*' -and $_.Name -match 'RNDIS|Remote NDIS' })
        $candidates = @(foreach ($identity in $identities) {
            $found = Get-NetAdapter -InterfaceIndex $identity.InterfaceIndex -ErrorAction SilentlyContinue
            if ($found.Status -eq 'Up') { [pscustomobject]@{ Adapter=$found; Identity=$identity } }
        })
        if ($candidates.Count -ne 1) { throw 'Подключите один планшет кабелем и включите USB-модем. Нужен один активный USB-сетевой адаптер.' }
        $adapter = $candidates[0].Adapter
        $identity = $candidates[0].Identity
        $previous = $records | Where-Object DeviceId -eq $identity.PNPDeviceID | Select-Object -First 1
        $originalDhcp = [string](Get-NetIPInterface -InterfaceIndex $adapter.ifIndex -AddressFamily IPv4).Dhcp
        $addresses = @(Get-NetIPAddress -InterfaceIndex $adapter.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue | Where-Object { $_.IPAddress -notlike '169.254.*' })
        if ($addresses.Count -gt 1) { throw 'На USB-адаптере несколько IPv4-адресов; настройка не изменена.' }
        if ($addresses.Count -eq 0) {
            if (Get-NetRoute -InterfaceIndex $adapter.ifIndex -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue) { throw 'USB уже используется как интернет-подключение; автоматическая настройка остановлена.' }
            if (Get-NetRoute -AddressFamily IPv4 | Where-Object { $_.InterfaceIndex -ne $adapter.ifIndex -and $_.DestinationPrefix -eq '192.168.42.0/24' }) { throw 'Подсеть USB уже используется другим интерфейсом.' }
            New-NetIPAddress -InterfaceIndex $adapter.ifIndex -IPAddress '192.168.42.2' -PrefixLength 24 | Out-Null
            $createdAddress = $true
            $addresses = @(Get-NetIPAddress -InterfaceIndex $adapter.ifIndex -IPAddress '192.168.42.2')
        }
        $ip = $addresses[0]
        if ($previous -and $previous.CreatedAddress -and $previous.Address -ne $ip.IPAddress) {
            throw 'Параметры USB изменены вручную. Исходная запись восстановления сохранена; настройка не изменена.'
        }
        if ($ip.PrefixLength -lt 24 -or $ip.PrefixLength -gt 30) { throw 'USB-сеть имеет нестандартную маску; параметры не изменены.' }
        $bytes = [Net.IPAddress]::Parse($ip.IPAddress).GetAddressBytes()
        $broadcastBytes = $bytes.Clone()
        for ($i=0; $i -lt 4; $i++) {
            $bits = [Math]::Min(8,[Math]::Max(0,$ip.PrefixLength-$i*8))
            $mask = (0xff -shl (8-$bits)) -band 0xff
            $bytes[$i] = $bytes[$i] -band $mask
            $broadcastBytes[$i] = $bytes[$i] -bor (0xff -bxor $mask)
        }
        $subnet = ([Net.IPAddress]::new($bytes)).ToString() + '/' + $ip.PrefixLength
        $broadcastAddress = ([Net.IPAddress]::new($broadcastBytes)).ToString()
        foreach ($protocol in @('TCP','UDP')) {
            $name = 'Andromon.USB.' + $protocol
            $ports = if ($protocol -eq 'TCP') { '44777-44778' } else { '44780' }
            $localAddresses = if ($protocol -eq 'TCP') { @($ip.IPAddress) } else { @($ip.IPAddress,$broadcastAddress) }
            $rule = Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
            if ($rule) {
                $rule | Set-NetFirewallRule -Program $executable -InterfaceAlias $adapter.Name -LocalAddress $localAddresses -RemoteAddress $subnet -Protocol $protocol -LocalPort $ports -Profile Any -Enabled True -Action Allow -Direction Inbound | Out-Null
            } else {
                New-NetFirewallRule -Name $name -DisplayName "Andromon USB ($protocol)" -Group 'Andromon USB' -Program $executable -InterfaceAlias $adapter.Name -LocalAddress $localAddresses -RemoteAddress $subnet -Protocol $protocol -LocalPort $ports -Profile Any -Enabled True -Action Allow -Direction Inbound | Out-Null
            }
        }
        New-Item -ItemType Directory -Path (Split-Path -Parent $statePath) -Force | Out-Null
        $record = if ($previous -and ($previous.CreatedAddress -or -not $createdAddress)) { $previous } else { [pscustomobject]@{DeviceId=$identity.PNPDeviceID; Address=$ip.IPAddress; CreatedAddress=$createdAddress; OriginalDhcp=$originalDhcp} }
        $records = @($records | Where-Object DeviceId -ne $identity.PNPDeviceID) + @($record)
        @{ Address=$ip.IPAddress; Networks=@($records) } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $statePath -Encoding utf8
        $result.Success = $true
        $result.Address = $ip.IPAddress
        $result.Message = "USB готов: $($ip.IPAddress). На планшете выберите USB. Интернет и ADB не нужны."
    }
} catch {
    $result.Message = $_.Exception.Message
    if ($createdAddress) {
        try {
            Get-NetIPAddress -InterfaceIndex $adapter.ifIndex -IPAddress '192.168.42.2' | Remove-NetIPAddress -Confirm:$false
            Set-NetIPInterface -InterfaceIndex $adapter.ifIndex -AddressFamily IPv4 -Dhcp $originalDhcp
        } catch { $result.Message += " Ошибка возврата USB-настроек: $($_.Exception.Message)" }
    }
}
$result | ConvertTo-Json | Set-Content -LiteralPath $ResultPath -Encoding utf8
if (-not $result.Success) { exit 1 }
