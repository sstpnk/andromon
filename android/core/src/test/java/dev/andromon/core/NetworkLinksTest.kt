package dev.andromon.core

import java.net.InetAddress
import java.net.Inet4Address
import org.junit.Assert.*
import org.junit.Test

class NetworkLinksTest {
    @Test fun usbDiscoveryStaysInsideItsOwnSubnet() {
        val usb = NetworkLink("rndis0", InetAddress.getByName("192.168.42.129") as Inet4Address, 24, ConnectionMode.USB)
        assertTrue(usb.contains(InetAddress.getByName("192.168.42.2")))
        assertFalse(usb.contains(InetAddress.getByName("192.168.1.17")))
        assertFalse(usb.contains(InetAddress.getByName("198.18.0.1")))
        assertEquals("192.168.42.255", usb.broadcast.hostAddress)
        val narrow = usb.copy(address = InetAddress.getByName("172.20.10.2") as Inet4Address, prefix = 28)
        assertEquals("172.20.10.15", narrow.broadcast.hostAddress)
        assertFalse(narrow.contains(InetAddress.getByName("172.20.10.16")))
    }
    @Test fun vpnAndLoopbackAreNotDiscoveryInterfaces() {
        assertEquals(ConnectionMode.USB, NetworkLinks.kind("rndis0"))
        assertEquals(ConnectionMode.USB, NetworkLinks.kind("usb0"))
        assertEquals(ConnectionMode.WIFI, NetworkLinks.kind("wlan0"))
        assertNull(NetworkLinks.kind("tun0"))
        assertNull(NetworkLinks.kind("lo"))
    }
}
