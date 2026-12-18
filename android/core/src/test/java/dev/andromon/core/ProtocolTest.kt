package dev.andromon.core

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.net.SocketTimeoutException
import java.nio.ByteBuffer

class ProtocolTest {
    private fun hex(text: String): ByteArray = text.chunked(2).map { it.toInt(16).toByte() }.toByteArray()

    @Test fun sharedHostVectorsRoundTrip() {
        val vectors = JSONObject(java.io.File(System.getProperty("andromon.vectors")!!).readText()).getJSONArray("framing")
        repeat(vectors.length()) { index ->
            val vector = vectors.getJSONObject(index)
            val limit = if (vector.getString("channel") == "control") Protocol.CONTROL_LIMIT else Protocol.MEDIA_LIMIT
            val bytes = hex(vector.getString("frame_hex"))
            val frame = Protocol.read(ByteArrayInputStream(bytes), limit)
            val expected = if (vector.has("payload_utf8")) vector.getString("payload_utf8").toByteArray() else hex(vector.getString("payload_hex"))
            assertArrayEquals(expected, frame.payload)
            assertEquals(vector.getString("message_type").removePrefix("0x").toInt(16), frame.type)
            val encoded = ByteArrayOutputStream()
            Protocol.write(encoded, frame, limit)
            assertArrayEquals(bytes, encoded.toByteArray())
        }
    }

    @Test fun timeoutsPreservePartialHeaderAndPayload() {
        val wire = hex("000000060168656c6c6f0000000114")
        for (timeoutAt in 1 until wire.size) {
            val source = object : InputStream() {
                var position = 0
                var timedOut = false
                override fun read(): Int {
                    if (position == timeoutAt && !timedOut) { timedOut = true; throw SocketTimeoutException() }
                    return if (position < wire.size) wire[position++].toInt() and 255 else -1
                }
                override fun read(target: ByteArray, offset: Int, length: Int): Int {
                    val value = read()
                    if (value < 0) return -1
                    target[offset] = value.toByte(); return 1
                }
            }
            val reader = Protocol.Reader(source, Protocol.CONTROL_LIMIT)
            fun next(): Protocol.Frame = try { reader.next() } catch (_: SocketTimeoutException) { reader.next() }
            assertEquals("hello", String(next().payload))
            assertEquals(0x14, next().type)
        }
    }

    @Test fun invalidLengthsAreRejectedBeforeAllocation() {
        for (length in listOf(0, -1, 65537, Int.MAX_VALUE)) {
            assertThrows(IOException::class.java) {
                Protocol.read(ByteArrayInputStream(ByteBuffer.allocate(4).putInt(length).array()), Protocol.CONTROL_LIMIT)
            }
        }
        assertThrows(EOFException::class.java) { Protocol.read(ByteArrayInputStream(hex("000000060168")), Protocol.CONTROL_LIMIT) }
    }

    @Test fun videoMatchesRustIdrVector() {
        val payload = hex("000000000000002a00000007030003000000026701000000026802000000026503")
        val frame = Protocol.video(payload)
        assertEquals(0L, frame.ptsUs)
        assertEquals(7L, frame.sequence)
        assertTrue(frame.keyframe)
        assertArrayEquals(hex("000000016701000000016802000000016503"), frame.annexB)
        assertThrows(IOException::class.java) { Protocol.video(payload.copyOf(payload.size - 1)) }
        assertThrows(IOException::class.java) { Protocol.video(payload + byteArrayOf(0)) }
        val missingParameters = hex("000000000000000000000000010001000000026503")
        assertThrows(IOException::class.java) { Protocol.video(missingParameters) }
    }

    @Test fun manualAddressBounds() {
        assertEquals(Endpoint("192.168.1.10", 44777), Endpoint.parse(" 192.168.1.10 "))
        assertEquals(Endpoint("desktop", 1234), Endpoint.parse("desktop:1234"))
        for (text in listOf("", "host:0", "host:65536", "host:abc", "https://host", "host:1:2")) {
            assertThrows(IllegalArgumentException::class.java) { Endpoint.parse(text) }
        }
    }
}
