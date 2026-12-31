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
    fun kind(interfaceName: String): ConnectionMode? {
        val name = interfaceName.lowercase(java.util.Locale.ROOT)
        return when {
            name.startsWith("rndis") || name.startsWith("usb") || name.startsWith("ncm") -> ConnectionMode.USB
            name.startsWith("wlan") || name.startsWith("wifi") || name.startsWith("eth") -> ConnectionMode.WIFI
            else -> null
        }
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
        val links = current(mode)
        val link = links.firstOrNull { it.contains(remote) }
            ?: throw NetworkRouteException(if (mode == ConnectionMode.USB) {
                if (links.isEmpty()) "USB-сеть не включена. Выполните шаги подготовки USB на этом экране."
                else "USB-сеть включена, но адрес ПК ${endpoint.address} вне её подсети. Выберите ПК в поиске USB или введите USB-адрес из окна хоста."
            } else if (links.isEmpty()) "На планшете нет подключения Wi-Fi. Включите Wi-Fi и подключитесь к той же сети, что и ПК."
            else "Адрес компьютера недоступен через Wi-Fi планшета. Укажите Wi-Fi / LAN адрес из окна хоста.")
        return endpoint.copy(localAddress = link.address.hostAddress, connectionMode = mode)
    }
}
