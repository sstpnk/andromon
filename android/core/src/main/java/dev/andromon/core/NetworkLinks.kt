package dev.andromon.core

import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface

enum class ConnectionMode { WIFI, USB }

data class NetworkLink(val name: String, val address: Inet4Address, val prefix: Int, val mode: ConnectionMode) {
    fun contains(peer: InetAddress): Boolean {
        if (peer !is Inet4Address || prefix !in 1..32) return false
        val own = address.address; val other = peer.address
        return (0..3).all { byte ->
            val bits = (prefix - byte * 8).coerceIn(0, 8)
            val mask = (0xff shl (8 - bits)) and 0xff
            (own[byte].toInt() and mask) == (other[byte].toInt() and mask)
        }
    }
    val broadcast: InetAddress get() {
        val bytes = address.address
        for (byte in bytes.indices) {
            val bits = (prefix - byte * 8).coerceIn(0, 8)
            val mask = (0xff shl (8 - bits)) and 0xff
            bytes[byte] = ((bytes[byte].toInt() and mask) or (mask xor 0xff)).toByte()
        }
        return InetAddress.getByAddress(bytes)
    }
}

object NetworkLinks {
    fun kind(name: String): ConnectionMode? = when {
        name.startsWith("rndis") || name.startsWith("usb") || name.startsWith("ncm") -> ConnectionMode.USB
        name.startsWith("wlan") || name.startsWith("wifi") || name.startsWith("eth") -> ConnectionMode.WIFI
        else -> null
    }
    fun current(mode: ConnectionMode): List<NetworkLink> = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
        .filter { it.isUp && !it.isLoopback && kind(it.name) == mode }
        .flatMap { iface -> iface.interfaceAddresses.mapNotNull { item ->
            val ip = item.address
            if (ip is Inet4Address && !ip.isLoopbackAddress && !ip.isLinkLocalAddress && item.networkPrefixLength in 1..30)
                NetworkLink(iface.name, ip, item.networkPrefixLength.toInt(), mode) else null
        } }

    fun bind(endpoint: Endpoint, mode: ConnectionMode): Endpoint {
        val remote = InetAddress.getByName(endpoint.address)
        val link = current(mode).firstOrNull { it.contains(remote) }
            ?: throw NetworkRouteException(if (mode == ConnectionMode.USB)
                "Нет USB-сети до этого ПК. Подключите кабель и настройте USB на хосте."
                else "Адрес компьютера недоступен через Wi-Fi планшета.")
        return endpoint.copy(localAddress = link.address.hostAddress, connectionMode = mode)
    }
}
