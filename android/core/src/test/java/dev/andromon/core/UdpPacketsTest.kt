package dev.andromon.core

import java.io.File
import java.nio.ByteBuffer
import java.util.Base64
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class UdpPacketsTest {
    @Test fun replayWindowSurvivesWrapReorderingAndForgedJumpsWithoutPacketCopies() {
        val key = ByteArray(32)
        val prefix = byteArrayOf(1, 2, 3, 4)
        fun packet(counter: Long): ByteArray {
            val header = "AMU1".toByteArray() + ByteBuffer.allocate(8).putLong(counter).array()
            val cipher = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(javax.crypto.Cipher.ENCRYPT_MODE, javax.crypto.spec.SecretKeySpec(key, "AES"),
                javax.crypto.spec.GCMParameterSpec(128, prefix + header.copyOfRange(4, 12)))
            cipher.updateAAD(header)
            return header + cipher.doFinal(byteArrayOf(42))
        }
        val codec = UdpCodec(key, prefix)
        assertArrayEquals(byteArrayOf(42), codec.open(packet(0)))
        assertNotNull(codec.open(packet(8191)))
        assertNull(codec.open(packet(0)))
        assertNotNull(codec.open(packet(8192)))
        assertNotNull(codec.open(packet(1)))
        assertNull(codec.open(packet(8191)))
        val forged = packet(Long.MAX_VALUE).also { it[it.lastIndex] = (it.last().toInt() xor 1).toByte() }
        assertNull(codec.open(forged))
        assertNotNull(codec.open(packet(8194)))
        val late = packet(8193)
        assertNotNull(codec.open(byteArrayOf(0, 0) + late + byteArrayOf(0), 2, late.size))
        assertNull(codec.open(late))
        assertNotNull(codec.open(packet(16384)))
        assertNull(codec.open(packet(8192)))
        assertNotNull(UdpCodec(key, prefix).open(packet(Long.MAX_VALUE)))
        assertNull(codec.open(late, -1, late.size))
        assertNull(codec.open(late, 1, late.size))
    }
    @Test fun crossLanguageEncryptionAndReplayProtection() {
        val vector = JSONObject(File(requireNotNull(System.getProperty("andromon.udp.vectors"))).readText())
        fun bytes(name: String) = Base64.getDecoder().decode(vector.getString(name))
        val codec = UdpCodec(bytes("key_b64"), bytes("prefix_b64"))
        val packet = bytes("wire_b64")
        val tampered = packet.copyOf().also { it[it.lastIndex] = (it.last().toInt() xor 1).toByte() }
        assertNull(codec.open(tampered))
        assertArrayEquals(bytes("plain_b64"), codec.open(packet))
        assertNull(codec.open(packet))
        assertArrayEquals(bytes("ack_b64"), codec.acknowledgement())
        assertNull(UdpCodec(ByteArray(32), bytes("prefix_b64")).open(packet))
    }

    private fun fragments(sequence: Int, size: Int = 3000): List<ByteArray> {
        val data = ByteArray(size) { (it % 251).toByte() }
        return (0 until (size + 1151) / 1152).map { index ->
            val length = minOf(1152, size - index * 1152)
            ByteBuffer.allocate(17 + length).put(1.toByte()).putInt(1).putInt(sequence)
                .putShort(index.toShort()).putShort(((size + 1151) / 1152).toShort()).putInt(size)
                .put(data, index * 1152, length).array()
        }
    }

    @Test fun reordersAndDeduplicatesFragmentsAndFrames() {
        val assembler = UdpAssembler()
        val first = fragments(10)
        assertTrue(assembler.push(first[2], 0).isEmpty())
        assertTrue(assembler.push(first[2], 1).isEmpty())
        assertTrue(assembler.push(first[0], 2).isEmpty())
        val ready = assembler.push(first[1], 3)
        assertEquals(1, ready.size)
        assertArrayEquals(ByteArray(3000) { (it % 251).toByte() }, ready.single().payload)
        assertTrue(assembler.push(first[0], 4).isEmpty())
        val third = fragments(12, 100)
        assertTrue(assembler.push(third[0], 10).isEmpty())
        val second = assembler.push(fragments(11, 100)[0], 20)
        assertEquals(2, second.size)
        assertEquals(0, assembler.bufferedBytes)
    }

    @Test fun expiresIncompleteFramesAndContinuesAfterLoss() {
        val assembler = UdpAssembler()
        assembler.push(fragments(1)[0], 0)
        assembler.push(fragments(2, 100)[0], 5)
        val ready = assembler.poll(200)
        assertEquals(1, ready.size)
        assertEquals(1L, assembler.losses)
        assertEquals(0, assembler.bufferedBytes)
    }

    @Test fun malformedAndLargeAssembliesStayBounded() {
        val assembler = UdpAssembler()
        assertTrue(assembler.push(fragments(1)[0].copyOf(18), 0).isEmpty())
        for (sequence in 2..20) assembler.push(fragments(sequence, 1024 * 1024)[0], sequence.toLong())
        assertTrue(assembler.bufferedBytes <= 4 * 1024 * 1024)
        assertTrue(assembler.losses > 0)
        assembler.poll(1000)
        assertEquals(0, assembler.bufferedBytes)
    }
}
