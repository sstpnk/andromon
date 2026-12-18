package dev.andromon.core

import java.io.DataOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

object Protocol {
    const val CONTROL_LIMIT = 65536
    const val MEDIA_LIMIT = 16777216
    data class Frame(val type: Int, val payload: ByteArray)

    /** Keeps partial bytes when a socket read times out, so the caller can run its watchdog. */
    class Reader(private val input: InputStream, private val limit: Int) {
        private val header = ByteArray(4)
        private var headerRead = 0
        private var type = -1
        private var body: ByteArray? = null
        private var bodyRead = 0
        fun next(): Frame {
            while (headerRead < 4) {
                val count = input.read(header, headerRead, 4 - headerRead)
                if (count < 0) throw java.io.EOFException()
                headerRead += count
            }
            if (body == null) {
                val length = ByteBuffer.wrap(header).int
                if (length !in 1..limit) throw IOException("Недопустимый размер кадра: $length")
                body = ByteArray(length - 1)
            }
            if (type < 0) { type = input.read(); if (type < 0) throw EOFException() }
            val bytes = body!!
            while (bodyRead < bytes.size) {
                val count = input.read(bytes, bodyRead, bytes.size - bodyRead)
                if (count < 0) throw java.io.EOFException()
                bodyRead += count
            }
            val frame = Frame(type, bytes)
            headerRead = 0; bodyRead = 0; body = null; type = -1
            return frame
        }
    }

    fun read(input: InputStream, limit: Int): Frame = Reader(input, limit).next()

    fun write(output: OutputStream, frame: Frame, limit: Int) {
        if (frame.type !in 0..255 || frame.payload.size >= limit) throw IOException("Слишком большой кадр")
        val data = DataOutputStream(output)
        data.writeInt(frame.payload.size + 1)
        data.writeByte(frame.type)
        data.write(frame.payload)
        data.flush()
    }

    data class Video(val ptsUs: Long, val sequence: Long, val keyframe: Boolean, val annexB: ByteArray)

    fun video(payload: ByteArray): Video {
        if (payload.size < 15) throw IOException("Неполный заголовок видео")
        val data = ByteBuffer.wrap(payload).order(ByteOrder.BIG_ENDIAN)
        val pts = data.long
        val sequence = data.int.toLong() and 0xffffffffL
        val flags = data.get().toInt() and 255
        val count = data.short.toInt() and 65535
        if (pts < 0 || count == 0 || count > data.remaining() / 5 || flags and 0xfc != 0) {
            throw IOException("Некорректный заголовок видео")
        }
        val result = ByteArray(payload.size - 15)
        var offset = 0
        val nalTypes = ArrayList<Int>(count)
        repeat(count) {
            if (data.remaining() < 4) throw IOException("Отсутствует длина NAL")
            val length = data.int
            if (length <= 0 || length > data.remaining()) throw IOException("Некорректная длина NAL")
            val start = data.position()
            if (length >= 3 && data[start] == 0.toByte() && data[start + 1] == 0.toByte() &&
                (data[start + 2] == 1.toByte() || (length >= 4 && data[start + 2] == 0.toByte() && data[start + 3] == 1.toByte()))) {
                throw IOException("Ожидался NAL без стартового кода")
            }
            nalTypes.add(data[start].toInt() and 31)
            result[offset + 3] = 1
            data.get(result, offset + 4, length)
            offset += 4 + length
        }
        if (data.hasRemaining()) throw IOException("Лишние байты видео")
        val idr = nalTypes.indexOf(5)
        val keyframe = flags and 1 != 0
        if (keyframe != (idr >= 0) || (keyframe &&
                (flags and 2 == 0 || idr < 2 || nalTypes[idr - 2] != 7 || nalTypes[idr - 1] != 8))) {
            throw IOException("IDR без SPS/PPS")
        }
        return Video(pts / 1000, sequence, keyframe, result)
    }
}

data class Endpoint(val address: String, val port: Int = 44777, val localAddress: String? = null,
                    val connectionMode: ConnectionMode = ConnectionMode.WIFI) {
    companion object {
        fun parse(value: String): Endpoint {
            val text = value.trim()
            require(text.isNotEmpty()) { "Введите IP-адрес компьютера" }
            val parts = text.split(':')
            require(parts.size <= 2 && parts[0].matches(Regex("[a-zA-Z0-9._-]+"))) { "Нужен IPv4 или имя компьютера и необязательный :порт" }
            val port = if (parts.size == 2) parts[1].toIntOrNull() ?: 0 else 44777
            require(port in 1..65535) { "Неверный порт" }
            return Endpoint(parts[0], port)
        }
    }
    override fun toString() = if (port == 44777) address else "$address:$port"
}

data class Host(val id: String, val name: String, val endpoint: Endpoint, val driver: Boolean)
