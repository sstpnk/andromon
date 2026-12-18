package dev.andromon.core

import java.nio.ByteBuffer
import java.security.GeneralSecurityException
import java.util.BitSet
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/** One receive key per TLS media session. Packet counters are authenticated and replay bounded. */
class UdpCodec(secret: ByteArray, private val prefix: ByteArray) {
    private val key = SecretKeySpec(secret, "AES")
    private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    private val seen = BitSet(8192)
    private val nonce = ByteArray(12).also { prefix.copyInto(it) }
    private var highest = -1L
    init { require(secret.size == 32 && prefix.size == 4) }

    fun open(packet: ByteArray, offset: Int = 0, length: Int = packet.size): ByteArray? {
        if (offset < 0 || length !in 29..1200 || offset > packet.size - length || MAGIC.indices.any { packet[offset + it] != MAGIC[it] }) return null
        val counter = ByteBuffer.wrap(packet, offset + 4, 8).long
        val slot = (counter and 8191).toInt()
        if (counter < 0 || counter <= highest - 8192 || counter <= highest && seen[slot]) return null
        val plain = try {
            ByteBuffer.wrap(nonce, 4, 8).putLong(counter)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, nonce))
            cipher.updateAAD(packet, offset, 12)
            cipher.doFinal(packet, offset + 12, length - 12)
        } catch (_: GeneralSecurityException) { return null }
        if (counter > highest) {
            if (highest < 0 || counter - highest >= 8192) seen.clear()
            else for (sequence in highest + 1..counter) seen.clear((sequence and 8191).toInt())
            highest = counter
        }
        seen.set(slot)
        return plain
    }

    fun acknowledgement(): ByteArray {
        val nonce = prefix.copyOf() + ByteArray(8)
        nonce[0] = (nonce[0].toInt() xor 0x80).toByte()
        val header = MAGIC + ByteArray(8)
        val encrypt = Cipher.getInstance("AES/GCM/NoPadding")
        encrypt.init(Cipher.ENCRYPT_MODE, key, GCMParameterSpec(128, nonce))
        encrypt.updateAAD(header)
        return header + encrypt.doFinal("ACK".toByteArray(Charsets.US_ASCII))
    }

    companion object { private val MAGIC = "AMU1".toByteArray(Charsets.US_ASCII) }
}

/** A short reorder window with hard bounds on allocations, fragment count and lifetime. */
class UdpAssembler {
    data class Video(val epoch: Long, val payload: ByteArray)
    private class Partial(val epoch: Long, val sequence: Long, val created: Long, size: Int, count: Int) {
        val data = ByteArray(size)
        val received = BooleanArray(count)
        var fragments = 0
    }
    private val pending = linkedMapOf<Long, Partial>()
    private var delivered = -1L
    var losses = 0L; private set
    val bufferedBytes get() = pending.values.sumOf { it.data.size }

    fun push(plain: ByteArray, now: Long): List<Video> {
        if (plain.size < 18 || plain[0] != 1.toByte()) return emptyList()
        val header = ByteBuffer.wrap(plain)
        header.get()
        val epoch = header.int.toLong() and 0xffffffffL
        val sequence = header.int.toLong() and 0xffffffffL
        val index = header.short.toInt() and 65535
        val count = header.short.toInt() and 65535
        val size = header.int
        if (epoch == 0L || size !in 15..MAX_FRAME || count != (size + CHUNK - 1) / CHUNK || index >= count || sequence <= delivered) return emptyList()
        if (header.remaining() != minOf(CHUNK, size - index * CHUNK)) return emptyList()
        val ready = poll(now).toMutableList()
        if (sequence <= delivered) return ready
        val frame = pending[sequence] ?: run {
            while (pending.size >= 6 || bufferedBytes + size > 4 * 1024 * 1024) {
                pending.remove(pending.keys.minOrNull()); losses++
            }
            Partial(epoch, sequence, now, size, count).also { pending[sequence] = it }
        }
        if (frame.epoch != epoch || frame.data.size != size || frame.received.size != count) return ready
        if (!frame.received[index]) {
            header.get(frame.data, index * CHUNK, header.remaining())
            frame.received[index] = true; frame.fragments++
        }
        ready.addAll(poll(now))
        return ready
    }

    fun poll(now: Long): List<Video> {
        val ready = ArrayList<Video>()
        while (pending.isNotEmpty()) {
            val first = pending.values.minByOrNull { it.sequence }!!
            if (first.fragments != first.received.size) {
                if (now - first.created < 180) break
                pending.remove(first.sequence); losses++; continue
            }
            if (delivered >= 0 && first.sequence > delivered + 1 && now - first.created < 35) break
            pending.remove(first.sequence)
            delivered = first.sequence
            ready.add(Video(first.epoch, first.data))
        }
        return ready
    }

    companion object { const val CHUNK = 1152; const val MAX_FRAME = 2 * 1024 * 1024 }
}
