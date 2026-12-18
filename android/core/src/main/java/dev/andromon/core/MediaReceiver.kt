package dev.andromon.core

import android.os.SystemClock
import android.util.Base64
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.IOException
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketTimeoutException
import java.security.GeneralSecurityException

/** TLS carries metadata and fallback video; only authenticated, complete UDP frames reach the decoder. */
class MediaReceiver(private val scope: CoroutineScope, private val reader: Protocol.Reader,
                    private val endpoint: Endpoint, private val diagnostics: DiagnosticLog) : AutoCloseable {
    data class Packet(val frame: Protocol.Frame, val epoch: Long = 0)
    private val events = Channel<Packet>(8)
    private val socket = try {
        DatagramSocket(null).apply {
            receiveBufferSize = 512 * 1024; soTimeout = 30
            bind(InetSocketAddress(endpoint.localAddress?.let { InetAddress.getByName(it) }, 0))
        }
    } catch (error: IOException) { diagnostics.record("UDP_UNAVAILABLE ${error.javaClass.simpleName}"); null }
    val port get() = socket?.localPort?.takeIf { it > 0 }
    @Volatile var lastUdp = 0L; private set
    @Volatile var transport = "TCP"; private set
    private var tlsJob: Job? = null
    private var udpJob: Job? = null

    fun start() {
        tlsJob = scope.launch {
            try {
                while (isActive) {
                    val frame = try { reader.next() } catch (_: SocketTimeoutException) { continue }
                    if (frame.type == 1) {
                        val json = JSONObject(String(frame.payload, Charsets.UTF_8))
                        if (json.optString("t") == "udp_offer") { offer(json); continue }
                        if (json.optString("t") == "media_transport") {
                            transport = if (json.optString("transport") == "udp") "UDP" else "TCP"
                            diagnostics.record("MEDIA_TRANSPORT $transport")
                        }
                    }
                    events.send(Packet(frame))
                }
            } catch (error: IOException) { events.close(error) }
        }
    }

    private fun offer(json: JSONObject) {
        val udp = socket ?: return
        if (udpJob != null || json.optInt("version") != 1 || json.optInt("port") !in 1..65535) return
        val codec = try { UdpCodec(Base64.decode(json.getString("key_b64"), Base64.NO_WRAP), Base64.decode(json.getString("prefix_b64"), Base64.NO_WRAP)) }
        catch (_: GeneralSecurityException) { return }
        catch (_: IllegalArgumentException) { return }
        udp.connect(InetAddress.getByName(endpoint.address), json.getInt("port"))
        val acknowledgement = codec.acknowledgement()
        udpJob = scope.launch {
            val assembler = UdpAssembler()
            val buffer = ByteArray(1201)
            try {
                while (isActive) {
                    val packet = DatagramPacket(buffer, buffer.size)
                    val videos = try {
                        udp.receive(packet)
                        val plain = codec.open(packet.data, packet.offset, packet.length) ?: continue
                        lastUdp = SystemClock.elapsedRealtime()
                        if (plain.contentEquals(byteArrayOf(0))) {
                            udp.send(DatagramPacket(acknowledgement, acknowledgement.size))
                            assembler.poll(lastUdp)
                        } else assembler.push(plain, lastUdp)
                    } catch (_: SocketTimeoutException) { assembler.poll(SystemClock.elapsedRealtime()) }
                    for (video in videos) events.trySend(Packet(Protocol.Frame(0x11, video.payload), video.epoch))
                }
            } catch (error: IOException) { if (isActive) diagnostics.record("UDP_RECEIVE_FAILURE ${error.javaClass.simpleName}") }
        }
    }

    suspend fun next(): Packet = withTimeoutOrNull(1000) { events.receive() } ?: throw SocketTimeoutException()

    override fun close() { socket?.close(); udpJob?.cancel(); tlsJob?.cancel(); events.cancel() }
}
