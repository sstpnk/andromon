package dev.andromon.core

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.delay
import java.util.concurrent.CopyOnWriteArrayList
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketTimeoutException
import java.net.URLDecoder

@Suppress("DEPRECATION")
class Discovery(context: Context, private val scope: CoroutineScope, private val found: (Host) -> Unit,
                private val status: (String) -> Unit) {
    private val nsd = context.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
    private val handler = Handler(Looper.getMainLooper())
    private var wanted = false
    private var active: NsdManager.DiscoveryListener? = null
    private var startingOrStopping = false
    @Volatile var mode = ConnectionMode.WIFI
    @Volatile private var generation = 0
    private val sockets = CopyOnWriteArrayList<DatagramSocket>()
    private var udpJob: Job? = null
    private var multicast: WifiManager.MulticastLock? = null
    private val resolves = ArrayDeque<NsdServiceInfo>()
    private var resolving = false

    fun start() {
        if (wanted) return
        wanted = true
        val currentGeneration = ++generation
        val selected = mode
        if (selected == ConnectionMode.WIFI) {
            multicast = wifi.createMulticastLock("andromon-discovery").apply { setReferenceCounted(false); acquire() }
            startNsd()
        }
        udpJob = scope.launch(Dispatchers.IO) {
            val owned = linkedMapOf<NetworkLink, DatagramSocket>()
            val buffer = ByteArray(1024)
            var probeAt = 0L
            var previousLinks: List<NetworkLink>? = null
            try {
                while (isActive && generation == currentGeneration) {
                    if (System.nanoTime() >= probeAt) {
                        val links = NetworkLinks.current(selected)
                        for (old in owned.keys.filter { it !in links }) {
                            owned.remove(old)?.let { it.close(); sockets.remove(it) }
                        }
                        for (link in links) {
                            try {
                                val socket = owned.getOrPut(link) {
                                    DatagramSocket(null).apply {
                                        reuseAddress = true; broadcast = true; soTimeout = 150
                                        try { bind(InetSocketAddress(link.address, 44780)) }
                                        catch (error: java.io.IOException) { close(); throw error }
                                        sockets.add(this)
                                    }
                                }
                                val probe = "ANDROMON/1?".toByteArray()
                                socket.send(DatagramPacket(probe, probe.size, link.broadcast, 44780))
                            } catch (error: java.io.IOException) {
                                owned.remove(link)?.let { it.close(); sockets.remove(it) }
                                handler.post { if (wanted && generation == currentGeneration) status("Поиск по ${selected.name} недоступен: ${error.message}") }
                            }
                        }
                        if (links != previousLinks) {
                            previousLinks = links
                            handler.post {
                                if (wanted && generation == currentGeneration) status(if (links.isEmpty()) {
                                    if (selected == ConnectionMode.USB) "USB-сеть не найдена. Выполните шаги подготовки ниже."
                                    else "Подключите планшет к Wi-Fi для поиска компьютера."
                                } else "${if (selected == ConnectionMode.USB) "USB-сеть" else "Wi-Fi"} готова · поиск ПК…")
                            }
                        }
                        probeAt = System.nanoTime() + 2_000_000_000L
                    }
                    if (owned.isEmpty()) { delay(300); continue }
                    for ((link, socket) in owned.toMap()) {
                        val packet = DatagramPacket(buffer, buffer.size)
                        try { socket.receive(packet) }
                        catch (_: SocketTimeoutException) { continue }
                        catch (_: java.net.SocketException) { if (!isActive) break else continue }
                        val message = String(packet.data, 0, packet.length, Charsets.UTF_8)
                        if (message.startsWith("ANDROMON/1 ") && link.contains(packet.address)) {
                            try { parse(JSONObject(message.substring(11)), packet.address.hostAddress ?: continue) }
                            catch (_: org.json.JSONException) { /* Ignore malformed discovery datagrams. */ }
                        }
                    }
                }
            } catch (error: java.io.IOException) {
                if (isActive) handler.post { if (generation == currentGeneration) status("Поиск недоступен: ${error.message}. Укажите адрес компьютера.") }
            } finally {
                owned.values.forEach { it.close(); sockets.remove(it) }
            }
        }
    }

    private fun parse(json: JSONObject, address: String) {
        val id = json.optString("id")
        val port = json.optInt("cport")
        if (json.optInt("v") != 1 || !id.matches(Regex("[a-fA-F0-9]{8}")) || port !in 1..65535) return
        val peer = InetAddress.getByName(address)
        val link = NetworkLinks.current(mode).firstOrNull { it.contains(peer) } ?: return
        val name = try { URLDecoder.decode(json.optString("name", id), "UTF-8") } catch (_: IllegalArgumentException) { return }
        val host = Host(id, name.take(128), Endpoint(address, port, link.address.hostAddress, mode), json.optString("drv") == "1")
        val currentGeneration = generation
        handler.post { if (wanted && generation == currentGeneration) found(host) }
    }

    private fun startNsd() {
        if (!wanted || mode != ConnectionMode.WIFI || active != null || startingOrStopping) return
        startingOrStopping = true
        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(type: String) { handler.post { startingOrStopping = false; if (!wanted) stopNsd() } }
            override fun onServiceFound(service: NsdServiceInfo) { handler.post {
                if (wanted && service.serviceType.contains("_andromon._tcp") && resolves.none { it.serviceName == service.serviceName }) {
                    resolves.add(service); resolveNext()
                }
            } }
            override fun onServiceLost(service: NsdServiceInfo) { }
            override fun onDiscoveryStopped(type: String) { handler.post {
                active = null; startingOrStopping = false
                if (wanted) handler.postDelayed({ startNsd() }, 700)
            } }
            override fun onStartDiscoveryFailed(type: String, code: Int) { handler.post {
                startingOrStopping = false
                // Stop even after ALREADY_ACTIVE, then wait for the framework's stopped callback.
                stopNsd()
            } }
            override fun onStopDiscoveryFailed(type: String, code: Int) { handler.post {
                active = null; startingOrStopping = false
                if (wanted) handler.postDelayed({ startNsd() }, 700)
            } }
        }
        active = listener
        nsd.discoverServices("_andromon._tcp.", NsdManager.PROTOCOL_DNS_SD, listener)
    }

    private fun stopNsd() {
        val listener = active ?: return
        if (startingOrStopping) return
        startingOrStopping = true
        try {
            nsd.stopServiceDiscovery(listener)
        } catch (_: IllegalArgumentException) {
            // Android 6 can remove a failed listener before the stop request reaches it.
            if (active === listener) { active = null; startingOrStopping = false }
            if (wanted) handler.postDelayed({ startNsd() }, 700)
        }
    }

    private fun resolveNext() {
        if (!wanted || resolving || resolves.isEmpty()) return
        val service = resolves.removeFirst()
        resolving = true
        nsd.resolveService(service, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, code: Int) { handler.post { resolving = false; resolveNext() } }
            override fun onServiceResolved(info: NsdServiceInfo) { handler.post {
                if (wanted) {
                    val json = JSONObject()
                    info.attributes.forEach { (name, value) -> json.put(name, String(value, Charsets.UTF_8)) }
                    if (!json.has("cport")) json.put("cport", info.port)
                    info.host?.hostAddress?.let { parse(json, it) }
                }
                resolving = false; resolveNext()
            } }
        })
    }

    fun stop() {
        wanted = false
        resolves.clear()
        stopNsd()
        generation++
        udpJob?.cancel(); sockets.forEach { it.close() }; sockets.clear()
        multicast?.let { if (it.isHeld) it.release() }; multicast = null
    }
}
