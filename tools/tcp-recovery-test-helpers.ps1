function Reset-AndromonTcpChannels {
    param([string]$ExecutablePath,[int]$HostProcessId,[string]$LocalAddress,[string]$PeerAddress)
    if ((Get-Process -Id $HostProcessId).Path -ne (Resolve-Path -LiteralPath $ExecutablePath).Path) {
        throw 'Unexpected owner of the tested connections'
    }
    if (-not ('AndromonAcceptanceTcp' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Net;
using System.Runtime.InteropServices;
public static class AndromonAcceptanceTcp {
    [StructLayout(LayoutKind.Sequential)]
    private struct Row { public uint State, LocalAddress, LocalPort, RemoteAddress, RemotePort; }
    [DllImport("iphlpapi.dll")] private static extern uint SetTcpEntry(ref Row row);
    public static uint Close(string localAddress, int localPort, string remoteAddress, int remotePort) {
        Row row = new Row();
        row.State = 12;
        row.LocalAddress = BitConverter.ToUInt32(IPAddress.Parse(localAddress).GetAddressBytes(), 0);
        row.RemoteAddress = BitConverter.ToUInt32(IPAddress.Parse(remoteAddress).GetAddressBytes(), 0);
        row.LocalPort = unchecked((uint)(ushort)IPAddress.HostToNetworkOrder((short)localPort));
        row.RemotePort = unchecked((uint)(ushort)IPAddress.HostToNetworkOrder((short)remotePort));
        return SetTcpEntry(ref row);
    }
}
'@
    }
    $closing = @(Get-NetTCPConnection -OwningProcess $HostProcessId -State Established -ErrorAction SilentlyContinue |
        Where-Object { $_.LocalAddress -eq $LocalAddress -and $_.RemoteAddress -eq $PeerAddress -and $_.LocalPort -in 44777,44778 })
    foreach ($channel in $closing) {
        $code = [AndromonAcceptanceTcp]::Close($channel.LocalAddress, $channel.LocalPort, $channel.RemoteAddress, $channel.RemotePort)
        if ($code -notin 0,1168) { throw "Could not reset the owned TCP connection: $code" }
        @{LocalPort=$channel.LocalPort; RemotePort=$channel.RemotePort; Result=$code}
    }
}
