package dev.andromon.core

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.SystemClock
import android.os.Handler
import android.os.HandlerThread
import android.util.Base64
import android.view.Surface
import org.json.JSONObject
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

internal class DecoderConfigurationException(message: String, cause: Throwable? = null) : IOException(message, cause)

class VideoDecoder(private var surface: Surface, private val diagnostics: DiagnosticLog) : AutoCloseable {
    private val callbacks = HandlerThread("andromon-decoder").apply { start() }
    private val inputs = LinkedBlockingQueue<Int>()
    private val failure = AtomicReference<Exception?>()
    val rendered = AtomicLong()
    private val pending = ConcurrentHashMap<Long, Long>()
    private val lastRendered = AtomicLong()
    private val renderQueueMs = AtomicLong()
    val queueMs: Long get() = if (SystemClock.elapsedRealtime() - lastRendered.get() < 3000) renderQueueMs.get() else 0
    @Volatile private var codec: MediaCodec? = null
    private var configuredSurface: Surface? = null
    private var formatKey = ""
    private var started = false
    private var metadata: JSONObject? = null
    private val rejected = HashSet<String>()
    var width = 0; private set
    var height = 0; private set

    companion object {
        private val decoders by lazy {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { info ->
                !info.isEncoder && info.supportedTypes.any { it.equals("video/avc", ignoreCase = true) }
            }
        }
        private fun candidates(w: Int, h: Int) = decoders.filter {
            it.getCapabilitiesForType("video/avc").videoCapabilities.isSizeSupported(w, h)
        }
        fun supportsSize(w: Int, h: Int): Boolean = candidates(w, h).isNotEmpty()
    }

    init {
        for (info in decoders) {
            val caps = info.getCapabilitiesForType("video/avc").videoCapabilities
            diagnostics.record("DECODER_CAPABILITIES name=${info.name} widths=${caps.supportedWidths} heights=${caps.supportedHeights} full_tablet=${caps.isSizeSupported(1920, 1200)}")
        }
    }

    fun configure(meta: JSONObject) {
        require(meta.getString("codec") == "h264") { "Поддерживается только H.264" }
        val w = meta.getInt("w"); val h = meta.getInt("h")
        require(w in 1..8192 && h in 1..8192 && w.toLong() * h <= 33554432) { "Неподдерживаемые размеры видео" }
        val key = "$w:$h:${meta.getString("sps_b64")}:${meta.getString("pps_b64")}"
        if (codec != null && started && configuredSurface === surface && key == formatKey && failure.get() == null) {
            diagnostics.record("DECODER_REUSE size=${w}x$h")
            return
        }
        val choices = candidates(w, h).filter { "$key:${it.name}" !in rejected }
        diagnostics.record("DECODER_CANDIDATES size=${w}x$h names=${choices.joinToString { it.name }}")
        if (choices.isEmpty()) throw DecoderConfigurationException("Планшет не поддерживает декодирование H.264 ${w}×$h. Выберите меньшее разрешение.")
        releaseCodec()
        var lastFailure: Exception? = null
        for (info in choices) {
            try {
                startCodec(info, meta, w, h)
                configuredSurface = surface; formatKey = key; metadata = meta
                return
            } catch (error: IOException) {
                lastFailure = error
            } catch (error: RuntimeException) {
                lastFailure = error
            }
            rejected.add("$key:${info.name}")
            diagnostics.record("DECODER_REJECTED name=${info.name} size=${w}x$h error=${lastFailure?.javaClass?.simpleName}: ${lastFailure?.message}")
            releaseCodec()
        }
        throw DecoderConfigurationException("Не удалось запустить видеодекодер для ${w}×$h. Выберите меньшее разрешение.", lastFailure)
    }

    private fun startCodec(info: MediaCodecInfo, meta: JSONObject, w: Int, h: Int) {
        inputs.clear(); failure.set(null); pending.clear(); renderQueueMs.set(0)
        width = w; height = h
        val decoder = MediaCodec.createByCodecName(info.name)
        codec = decoder
        decoder.setCallback(object : MediaCodec.Callback() {
            override fun onInputBufferAvailable(codec: MediaCodec, index: Int) { if (codec === this@VideoDecoder.codec) inputs.offer(index) }
            override fun onOutputBufferAvailable(codec: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
                if (codec !== this@VideoDecoder.codec) return
                try {
                    codec.releaseOutputBuffer(index, surface.isValid)
                } catch (error: IllegalStateException) { failure.compareAndSet(null, error) }
            }
            override fun onError(codec: MediaCodec, error: MediaCodec.CodecException) {
                if (codec === this@VideoDecoder.codec) {
                    diagnostics.record("DECODER_CALLBACK_ERROR name=${codec.name} diagnostic=${error.diagnosticInfo} recoverable=${error.isRecoverable} transient=${error.isTransient}")
                    failure.set(error)
                }
            }
            override fun onOutputFormatChanged(codec: MediaCodec, format: MediaFormat) {
                if (codec === this@VideoDecoder.codec) diagnostics.record("VIDEO_FORMAT ${format.getInteger(MediaFormat.KEY_WIDTH)}x${format.getInteger(MediaFormat.KEY_HEIGHT)}")
            }
        }, Handler(callbacks.looper))
        decoder.setOnFrameRenderedListener({ active, pts, renderedNs ->
            if (active === codec) {
                val now = SystemClock.elapsedRealtime()
                pending.remove(pts)?.let { queued -> RenderTiming.latencyMs(queued, renderedNs)?.let(renderQueueMs::set) }
                lastRendered.set(now)
                val count = rendered.incrementAndGet()
                if (count == 1L || count % 300L == 0L) diagnostics.record("VIDEO_RENDERED count=$count size=${width}x$height")
            }
        }, Handler(callbacks.looper))
        val format = MediaFormat.createVideoFormat("video/avc", w, h)
        fun parameter(name: String): ByteBuffer {
            val nal = Base64.decode(meta.getString(name), Base64.DEFAULT)
            require(nal.isNotEmpty() && nal.size <= 65536) { "Некорректный SPS/PPS" }
            return ByteBuffer.wrap(byteArrayOf(0, 0, 0, 1) + nal)
        }
        format.setByteBuffer("csd-0", parameter("sps_b64"))
        format.setByteBuffer("csd-1", parameter("pps_b64"))
        format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, (w.toLong() * h * 2).coerceAtMost(Protocol.MEDIA_LIMIT.toLong()).toInt())
        if (Build.VERSION.SDK_INT >= 30 && decoder.codecInfo.getCapabilitiesForType("video/avc")
                .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }
        decoder.configure(format, surface, null, 0)
        decoder.start()
        started = true
        diagnostics.record("DECODER name=${decoder.name} size=${w}x$h")
    }

    fun queue(frame: Protocol.Video): Boolean {
        failure.get()?.let { return recover(it) }
        val decoder = codec ?: throw IOException("Видео пришло до параметров декодера")
        val index = inputs.poll(100, TimeUnit.MILLISECONDS) ?: return false
        try {
            val buffer = decoder.getInputBuffer(index) ?: throw IOException("Нет входного буфера декодера")
            if (buffer.capacity() < frame.annexB.size) return recover(IOException("Кадр больше буфера декодера"))
            buffer.clear(); buffer.put(frame.annexB)
            if (pending.size >= 64) pending.clear()
            pending[frame.ptsUs] = System.nanoTime()
            decoder.queueInputBuffer(index, 0, frame.annexB.size, frame.ptsUs, 0)
            return true
        } catch (error: IllegalStateException) {
            return recover(error)
        }
    }
    private fun recover(error: Exception): Boolean {
        val name = codec?.name ?: throw DecoderConfigurationException("Видеодекодер недоступен", error)
        diagnostics.record("DECODER_FAILURE name=$name error=${error.javaClass.simpleName}: ${error.message}")
        rejected.add("$formatKey:$name")
        failure.set(error)
        configure(metadata ?: throw DecoderConfigurationException("Нет параметров для восстановления видеодекодера", error))
        return false // The replacement decoder needs the next IDR.
    }
    fun outputSurface(value: Surface, forceReconfigure: Boolean = false) {
        surface = value
        if (forceReconfigure) formatKey = ""
    }

    private fun releaseCodec() {
        val current = codec
        codec = null
        current?.let { decoder ->
            try { if (started) decoder.stop() }
            catch (error: IllegalStateException) { diagnostics.record("DECODER_STOP ${error.message}") }
            finally {
                started = false
                try { decoder.release() }
                catch (error: IllegalStateException) { diagnostics.record("DECODER_RELEASE ${error.message}") }
            }
        }
    }

    override fun close() {
        try { releaseCodec() } finally { callbacks.quitSafely(); callbacks.join(1000) }
    }
}
