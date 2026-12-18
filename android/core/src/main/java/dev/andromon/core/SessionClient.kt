package dev.andromon.core

import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.view.Surface
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.TimeoutCancellationException
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.IOException
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

enum class Phase { IDLE, WAITING, CONNECTING, PAIRING, STREAMING, DISCONNECTING, ERROR }
data class ClientState(
    val phase: Phase = Phase.IDLE,
    val message: String = "Выберите компьютер или введите его IP-адрес",
    val host: String = "",
    val width: Int = 1920, val height: Int = 1080,
    val rendered: Long = 0, val dropped: Long = 0, val fps: Int = 0,
    val pinError: String = "",
    val changingMode: Boolean = false,
    val mirrored: Boolean = false,
    val bitrateKbps: Int = 0, val targetFps: Int = 30,
    val notice: String = "",
    val mediaTransport: String = "TCP",
)

class SessionClient(context: Context) : AutoCloseable {
    private val app = context.applicationContext
    private val store = TrustStore(app)
    private val preferences = app.getSharedPreferences("ui", Context.MODE_PRIVATE)
    private val diagnostics = DiagnosticLog(app)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val mutableState = MutableStateFlow(ClientState())
    val state = mutableState.asStateFlow()
    private val pointerEvents = MutableSharedFlow<JSONObject>(extraBufferCapacity = 64)
    val remotePointer = pointerEvents.asSharedFlow()
    private val sockets = CopyOnWriteArrayList<Socket>()
    @Volatile private var mediaReceiver: MediaReceiver? = null
    private val mids = AtomicLong()
    private val surfaceVersion = AtomicLong()
    @Volatile private var job: Job? = null
    @Volatile private var outgoing: Channel<JSONObject>? = null
    @Volatile private var pin: CompletableDeferred<String>? = null
    @Volatile private var activeSurface: Surface? = null
    @Volatile private var intentional = false
    @Volatile private var foreground = false
    @Volatile private var automatic = preferences.getBoolean("reconnect_enabled", false)
    private val target = AtomicReference<Endpoint?>()
    private val targetIdentity = AtomicReference<TrustStore.Entry?>()
    private val lifecycleLock = Any()
    private var lastKeyframeRequest = 0L
    private var lastMove = 0L
    private var lastHostMid = 0L
    @Volatile private var desiredMode = VideoMode.default
    @Volatile private var qualityMode = app.getSharedPreferences("stream_overlay", Context.MODE_PRIVATE).getString("quality", "auto") ?: "auto"
    @Volatile private var overlayLayout: JSONObject? = null
    @Volatile private var remoteUiSupported = false

    fun connect(endpoint: Endpoint, preferredMode: VideoMode = VideoMode.default) {
        if (job?.isCompleted == false) return
        targetIdentity.set(store.load(endpoint))
        automatic = targetIdentity.get() != null
        begin(endpoint, preferredMode, true)
    }

    fun resume() {
        foreground = true
        if (!automatic || job?.isActive == true && !intentional) return
        scope.launch {
            job?.join()
            if (!foreground || !automatic || job?.isActive == true) return@launch
            val id = preferences.getString("reconnect_host", null) ?: return@launch
            val identity = store.forHost(id) ?: return@launch
            val address = preferences.getString("reconnect_address", null) ?: return@launch
            val mode = if (preferences.getString("reconnect_transport", "WIFI") == "USB") ConnectionMode.USB else ConnectionMode.WIFI
            targetIdentity.set(identity)
            val video = VideoMode.saved(preferences.getInt("mode_w", 1280), preferences.getInt("mode_h", 800))
                .oriented(app.getSharedPreferences("stream_overlay", Context.MODE_PRIVATE).getBoolean("portrait", false))
            begin(Endpoint.parse(address).copy(connectionMode = mode), video, false)
        }
    }

    fun discovered(host: Host) {
        val expected = targetIdentity.get() ?: return
        val current = target.get() ?: return
        if (automatic && host.id == expected.hostId && host.endpoint.connectionMode == current.connectionMode) target.set(host.endpoint)
    }

    fun pause() { foreground = false; stop() }

    private fun begin(endpoint: Endpoint, preferredMode: VideoMode, allowPairing: Boolean) {
        if (job?.isCompleted == false) return
        target.set(endpoint)
        desiredMode = preferredMode
        intentional = false
        mids.set(0); lastHostMid = 0; lastKeyframeRequest = 0; lastMove = 0
        activeSurface = null
        mutableState.value = ClientState(Phase.CONNECTING, "Подключение к $endpoint…")
        diagnostics.record("CONNECT endpoint=$endpoint transport=${endpoint.connectionMode} local=${endpoint.localAddress}")
        job = scope.launch {
            try {
                var recoveries = 0
                var pairingAllowed = allowPairing
                while (isActive) {
                    try {
                        session(target.get() ?: endpoint, pairingAllowed)
                        break
                    } catch (error: IOException) {
                        if (!ReconnectPolicy.retryable(error) || intentional || !foreground || targetIdentity.get() == null) throw error
                        if (state.value.rendered >= 30) recoveries = 0
                        closeSockets(); outgoing?.close(); outgoing = null
                        activeSurface = null
                        lastHostMid = 0
                        pairingAllowed = false
                        val wait = ReconnectPolicy.delayMillis(recoveries)
                        recoveries = minOf(recoveries + 1, 4)
                        diagnostics.record("RECONNECT_WAIT delay_ms=$wait reason=${error.javaClass.simpleName}")
                        mutableState.update { it.copy(phase = Phase.WAITING, rendered = 0, changingMode = false,
                            message = "Ожидание доверенного ПК. Повтор через ${wait / 1000.0} с…") }
                        delay(wait)
                        lastHostMid = 0
                        mutableState.update { it.copy(phase = Phase.CONNECTING, message = "Повторное подключение…") }
                    }
                }
            } catch (error: CancellationException) {
                if (error is TimeoutCancellationException && !intentional) {
                    automatic = false
                    preferences.edit().putBoolean("reconnect_enabled", false).apply()
                    diagnostics.record("SURFACE_TIMEOUT")
                    mutableState.update { it.copy(phase = Phase.ERROR, message = "Не удалось подготовить экран планшета. Подключитесь снова.") }
                } else throw error
            } catch (error: Exception) {
                if (!intentional) {
                    automatic = false
                    preferences.edit().putBoolean("reconnect_enabled", false).apply()
                    diagnostics.record("SESSION_ERROR ${error.javaClass.simpleName}: ${error.message}")
                    mutableState.update { it.copy(phase = Phase.ERROR, message = readable(error)) }
                }
            } finally {
                closeSockets()
                outgoing?.close(); outgoing = null
                pin?.cancel(); pin = null
                diagnostics.record("SESSION_CLOSED intentional=$intentional")
            }
        }.also { connection ->
            connection.invokeOnCompletion {
                if (intentional) mutableState.value = ClientState(message = "Отключено. Можно подключиться снова.")
            }
        }
    }

    private fun register(socket: Socket) { sockets.add(socket); if (intentional) socket.close() }
    private fun detachSockets(): List<Socket> = sockets.toList().also { sockets.removeAll(it.toSet()) }
    private fun closeSockets() { mediaReceiver?.close(); mediaReceiver = null; closeSockets(detachSockets()) }
    private fun closeSockets(detached: List<Socket>) { detached.forEach { try { it.close() } catch (_: IOException) { } } }

    private suspend fun session(candidateEndpoint: Endpoint, allowPairing: Boolean) = coroutineScope {
        val endpoint = NetworkLinks.bind(candidateEndpoint, candidateEndpoint.connectionMode)
        diagnostics.record("NETWORK_ROUTE transport=${endpoint.connectionMode} local=${endpoint.localAddress} peer=${endpoint.address}")
        var saved = if (allowPairing) store.load(endpoint) else targetIdentity.get()
        if (!allowPairing && saved == null) throw TrustRequiredException("Для автоподключения требуется сохранённое доверие к ПК")
        val control = PinnedTls.connect(endpoint, saved?.key, ::register)
        diagnostics.record("TLS_CONTROL protocol=${control.socket.session.protocol} pinned=${saved != null}")
        val input = BufferedInputStream(control.socket.inputStream)
        val output = BufferedOutputStream(control.socket.outputStream)
        fun write(message: JSONObject) { writeJson(output, message) }
        fun read(): JSONObject = readJson(input)
        write(message("hello").put("proto", 1).put("client_id", store.clientId)
            .put("name", Build.MODEL).put("model", Build.MODEL).put("sdk", Build.VERSION.SDK_INT)
            .put("screen", JSONObject().put("w", app.resources.displayMetrics.widthPixels)
                .put("h", app.resources.displayMetrics.heightPixels).put("density", app.resources.displayMetrics.density)
                .put("orientation", "landscape"))
            .put("caps", JSONArray(listOf("touch", "h264"))))
        val hello = read()
        expect(hello, "hello_ack")
        if (hello.getInt("proto") != 1) throw IOException("Несовместимая версия хоста")
        val hostId = hello.getString("host_id")
        if (saved != null && saved.hostId != hostId) throw TrustRequiredException("Идентификатор компьютера изменился. Удалите сохранённое доверие вручную.")
        if (saved == null) {
            saved = store.find(endpoint, hostId, control.publicKey)
            saved?.let { store.save(endpoint, it); diagnostics.record("TRUST_REUSED identity_confirmed=true") }
        }
        val hostName = hello.getString("name")
        remoteUiSupported = hello.optJSONArray("features")?.let { values -> (0 until values.length()).any { values.optString(it) == "remote_ui" } } ?: false
        mutableState.update { it.copy(host = hostName, message = "Сопряжение с $hostName") }

        suspend fun pair(): TrustStore.Entry {
            write(message("pair_request").put("name", Build.MODEL).put("device_id", store.clientId))
            expect(read(), "pair_challenge")
            for (attempt in 0..4) {
                val response = CompletableDeferred<String>()
                pin = response
                mutableState.update { it.copy(phase = Phase.PAIRING, message = "Введите код из окна Andromon Host на компьютере", pinError = if (attempt == 0) "" else "Неверный код. Проверьте код на компьютере.") }
                val code = withTimeout(120_000) { response.await() }
                pin = null
                write(message("pair_confirm").put("code", code))
                val result = read()
                if (result.optString("err") == "E_PAIR_CODE") continue
                expect(result, "pair_ok")
                val token = result.getString("token")
                if (!token.matches(Regex("[0-9a-f]{64}"))) throw IOException("Хост прислал некорректный токен")
                val entry = TrustStore.Entry(hostId, control.publicKey, token)
                store.save(endpoint, entry)
                diagnostics.record("PAIR_OK")
                return entry
            }
            throw IOException("Слишком много попыток. Подождите минуту и подключитесь снова.")
        }

        if (!allowPairing && (saved == null || !hello.optBoolean("paired"))) throw TrustRequiredException("Доступ отозван. Подключитесь вручную для нового сопряжения.")
        if (saved == null || !hello.optBoolean("paired")) saved = pair()
        var ready: JSONObject
        write(message("auth").put("client_id", store.clientId).put("token", saved!!.token))
        ready = read()
        if (ready.optString("err") == "E_AUTH") {
            store.remove(endpoint)
            if (!allowPairing) throw TrustRequiredException("Доступ отозван. Подключитесь вручную для нового сопряжения.")
            saved = pair()
            write(message("auth").put("client_id", store.clientId).put("token", saved!!.token))
            ready = read()
        }
        expect(ready, "ready")
        synchronized(lifecycleLock) {
            if (!isActive || intentional || !foreground) throw CancellationException("Connection cancelled")
            store.save(endpoint, saved!!)
            targetIdentity.set(saved)
            automatic = true
            preferences.edit().putBoolean("reconnect_enabled", true).putString("reconnect_host", hostId)
                .putString("reconnect_address", endpoint.toString()).putString("reconnect_transport", endpoint.connectionMode.name).apply()
        }
        diagnostics.record("SESSION_READY")
        write(message("start_media"))
        expect(read(), "media_ready")
        val sessionId = ready.getString("session_id")
        if (!sessionId.matches(Regex("[a-f0-9]{64}"))) throw IOException("Некорректный идентификатор сеанса")
        val mediaPort = ready.getInt("mport")
        if (mediaPort !in 1..65535) throw IOException("Некорректный медиапорт")
        val media = PinnedTls.connect(endpoint.copy(port = mediaPort), control.publicKey, ::register)
        diagnostics.record("TLS_MEDIA protocol=${media.socket.session.protocol} pinned=true")
        val mediaInput = BufferedInputStream(media.socket.inputStream, 128 * 1024)
        val mediaReader = Protocol.Reader(mediaInput, Protocol.MEDIA_LIMIT)
        val receiver = MediaReceiver(this, mediaReader, endpoint, diagnostics)
        mediaReceiver = receiver
        val binding = JSONObject().put("t", "media_bind").put("session_id", sessionId)
        receiver.port?.let { binding.put("udp_port", it) }
        writeJson(media.socket.outputStream, binding)
        media.socket.soTimeout = 1000
        receiver.start()
        control.socket.soTimeout = 6000
        val commands = Channel<JSONObject>(128)
        outgoing = commands
        val mode = ready.getJSONObject("mode")
        mutableState.update { it.copy(phase = Phase.STREAMING, message = "Ожидание первого кадра…", width = mode.getInt("w"), height = mode.getInt("h"), pinError = "") }
        val controlFailure = AtomicReference<IOException?>()
        val writer = launch {
            try { for (command in commands) write(command) }
            catch (error: IOException) {
                if (isActive) {
                    controlFailure.compareAndSet(null, error)
                    diagnostics.record("CONTROL_WRITE_FAILURE ${error.javaClass.simpleName}: ${error.message}")
                    closeSockets(); throw error
                }
            }
        }
        val rttMs = AtomicLong()
        val jitterMicros = AtomicLong()
        val mediaLagMicros = AtomicLong()
        val feedbackAfter = AtomicLong(Long.MAX_VALUE)
        var jitterMs = 0.0
        var mediaLagMs = 0.0
        val controlReader = launch {
            try {
            while (isActive) {
                val reply = read()
                when (reply.optString("t")) {
                    "pong" -> if (reply.has("ts")) rttMs.set((SystemClock.elapsedRealtime() - reply.optLong("ts")).coerceIn(0, 60000))
                    "ui_pointer" -> pointerEvents.emit(reply)
                    "video_params", "mode_changed", "ui_ready" -> Unit
                    else -> if (reply.has("err")) {
                        if (reply.optString("err") == "E_MODE") mutableState.update { it.copy(changingMode = false, message = "Этот режим экрана недоступен. Сохранён текущий режим.") }
                        else if (reply.optString("err") == "E_INPUT") {
                            diagnostics.record("INPUT_REJECTED session_kept=true")
                            mutableState.update { it.copy(message = "Хост отклонил событие ввода; видеосеанс сохранён.") }
                        }
                        else if (reply.optString("err") == "E_NOT_READY") diagnostics.record("RECOVERY_DEFERRED session_kept=true")
                        else throw HostRejectedException(reply.optString("err"), errorMessage(reply.optString("err")))
                    }
                }
            }
            } catch (error: IOException) {
                if (isActive) {
                    controlFailure.compareAndSet(null, error)
                    diagnostics.record("CONTROL_READ_FAILURE ${error.javaClass.simpleName}: ${error.message}")
                    closeSockets(); throw error
                }
            }
        }
        val surface = awaitSurface()
        val decoder = VideoDecoder(surface, diagnostics)
        var decoderSurfaceVersion = surfaceVersion.get()
        var metadata: JSONObject? = null
        var restoringMode: VideoMode? = null
        var restoreStarted = 0L
        val heartbeat = launch {
            var previous = 0L
            while (isActive) {
                commands.send(message("ping").put("ts", SystemClock.elapsedRealtime()))
                val count = decoder.rendered.get()
                mutableState.update { it.copy(rendered = count, fps = ((count - previous) / 2).toInt()) }
                previous = count
                if (SystemClock.elapsedRealtime() >= feedbackAfter.get()) commands.send(message("stats").put("fps", state.value.fps).put("decoded", count)
                    .put("dropped", state.value.dropped).put("queue_ms", (decoder.queueMs + mediaLagMicros.get() / 1000.0).coerceIn(0.0, 60000.0)).put("rtt_ms", rttMs.get()).put("jitter_ms", (jitterMicros.get() / 1000.0).coerceIn(0.0, 60000.0)))
                if (remoteUiSupported) overlayLayout?.let { commands.send(JSONObject(it.toString())) }
                delay(2000)
            }
        }
        try {
            var previousSequence = -1L
            var previousPts = -1L
            var waitingKeyframe = true
            var initialModeRequested = false
            var qualityConfigured = false
            var previousArrival = 0L
            var arrivalPts = 0L
            var minimumClockOffset = Double.POSITIVE_INFINITY
            var lastVideo = SystemClock.elapsedRealtime()
            var lastMedia = lastVideo
            var fallbackRequested = false
            while (isActive) {
                val now = SystemClock.elapsedRealtime()
                if (!fallbackRequested && receiver.transport == "UDP" &&
                    (now - receiver.lastUdp > 2500 || (now - lastMedia > 2500 && now - lastVideo > 2500))) {
                    fallbackRequested = true
                    commands.send(message("media_fallback"))
                    requestKeyframe()
                    diagnostics.record("UDP_FALLBACK requested=true")
                }
                if (restoringMode != null && SystemClock.elapsedRealtime() - restoreStarted > 10000) {
                    throw IOException("Не удалось вернуть рабочее разрешение экрана. Подключитесь снова.")
                }
                val packet = try { receiver.next() } catch (error: SocketTimeoutException) {
                    val idle = SystemClock.elapsedRealtime() - lastMedia
                    if (idle > 6000) throw IOException("Видеопоток остановился. Подключитесь снова.", error)
                    if (idle > 2000) requestKeyframe()
                    continue
                }
                val frame = packet.frame
                lastMedia = SystemClock.elapsedRealtime()
                when (frame.type) {
                    1 -> mutableState.update { it.copy(mediaTransport = receiver.transport) }
                    0x10 -> {
                        val meta = JSONObject(String(frame.payload, Charsets.UTF_8))
                        val incomingMode = VideoMode(meta.getInt("w"), meta.getInt("h"))
                        if (restoringMode != null && incomingMode != restoringMode) continue
                        decoder.outputSurface(awaitSurface(), decoderSurfaceVersion != surfaceVersion.get())
                        decoderSurfaceVersion = surfaceVersion.get()
                        try {
                            decoder.configure(meta)
                        } catch (error: DecoderConfigurationException) {
                            val previous = metadata ?: throw error
                            val working = VideoMode(previous.getInt("w"), previous.getInt("h"))
                            if (working == incomingMode || meta.optBoolean("mirrored")) throw error
                            restoringMode = working; desiredMode = working
                            restoreStarted = SystemClock.elapsedRealtime()
                            diagnostics.record("MODE_ROLLBACK rejected=${incomingMode.width}x${incomingMode.height} restore=${working.width}x${working.height} reason=${error.message}")
                            commands.send(message("mode_request").put("w", working.width).put("h", working.height).put("refresh", 60))
                            mutableState.update { it.copy(changingMode = true, notice = "Не удалось включить ${incomingMode.label}. Возвращаю ${working.label}.") }
                            continue
                        }
                        restoringMode = null
                        feedbackAfter.set(SystemClock.elapsedRealtime() + 2500)
                        previousArrival = 0L; minimumClockOffset = Double.POSITIVE_INFINITY
                        jitterMs = 0.0; mediaLagMs = 0.0; jitterMicros.set(0); mediaLagMicros.set(0)
                        metadata = meta
                        waitingKeyframe = true
                        mutableState.update { it.copy(width = decoder.width, height = decoder.height,
                            mirrored = meta.optBoolean("mirrored"), bitrateKbps = meta.optInt("bitrate_kbps"), targetFps = meta.optInt("fps", 30),
                            changingMode = it.changingMode && (decoder.width != desiredMode.width || decoder.height != desiredMode.height), message = "Видео подключено") }
                        if (!initialModeRequested) {
                            initialModeRequested = true
                            if (!meta.optBoolean("mirrored") && (decoder.width != desiredMode.width || decoder.height != desiredMode.height)) resolution(desiredMode)
                        }
                        if (!qualityConfigured && !state.value.changingMode) { qualityConfigured = true; setQuality(qualityMode) }
                    }
                    0x11 -> {
                        if (packet.epoch != 0L && (receiver.transport != "UDP" || packet.epoch != metadata?.optLong("udp_epoch"))) continue
                        if (restoringMode != null) continue
                        if (activeSurface?.isValid != true || decoderSurfaceVersion != surfaceVersion.get()) {
                            decoder.outputSurface(awaitSurface(), true)
                            decoderSurfaceVersion = surfaceVersion.get()
                            metadata?.let { decoder.configure(it) }
                            waitingKeyframe = true
                            requestKeyframe()
                        }
                        val video = Protocol.video(frame.payload)
                        val arrived = SystemClock.elapsedRealtime()
                        if (previousArrival > 0 && video.ptsUs > arrivalPts) {
                            val variation = kotlin.math.abs((arrived - previousArrival) - (video.ptsUs - arrivalPts) / 1000.0)
                            jitterMs += (variation - jitterMs) / 16.0
                        }
                        val clockOffset = arrived - video.ptsUs / 1000.0
                        val clockDriftAllowance = if (previousArrival == 0L) 0.0 else (arrived - previousArrival) * 0.0001
                        minimumClockOffset = minOf(clockOffset, minimumClockOffset + clockDriftAllowance)
                        mediaLagMs = (clockOffset - minimumClockOffset).coerceIn(0.0, 10000.0)
                        mediaLagMicros.set((mediaLagMs * 1000).toLong()); jitterMicros.set((jitterMs * 1000).toLong())
                        previousArrival = arrived; arrivalPts = video.ptsUs
                        if (video.ptsUs < previousPts || (previousSequence >= 0 && video.sequence <= previousSequence)) throw IOException("Нарушена последовательность видео")
                        if (previousSequence >= 0 && video.sequence != previousSequence + 1) waitingKeyframe = true
                        previousSequence = video.sequence; previousPts = video.ptsUs
                        if (video.keyframe) waitingKeyframe = false
                        if (waitingKeyframe || !decoder.queue(video)) {
                            waitingKeyframe = true
                            mutableState.update { it.copy(dropped = it.dropped + 1) }
                            requestKeyframe()
                        }
                        lastVideo = SystemClock.elapsedRealtime()
                    }
                    0x14 -> if (SystemClock.elapsedRealtime() - lastVideo > 2000) requestKeyframe()
                    else -> Unit
                }
            }
        } catch (error: Exception) {
            if (error !is CancellationException) diagnostics.record("MEDIA_FAILURE ${error.javaClass.simpleName}: ${error.message} cause=${error.cause?.javaClass?.simpleName}: ${error.cause?.message}")
            throw controlFailure.get() ?: error
        } finally {
            heartbeat.cancel(); controlReader.cancel(); writer.cancel()
            receiver.close()
            closeSockets()
            decoder.close()
        }
    }

    private fun message(type: String) = JSONObject().put("t", type)
    private fun writeJson(output: java.io.OutputStream, message: JSONObject) {
        if (message.optString("t") != "media_bind") message.put("mid", mids.incrementAndGet())
        Protocol.write(output, Protocol.Frame(1, message.toString().toByteArray(Charsets.UTF_8)), Protocol.CONTROL_LIMIT)
    }
    private fun readJson(input: java.io.InputStream): JSONObject {
        val frame = Protocol.read(input, Protocol.CONTROL_LIMIT)
        if (frame.type != 1) throw IOException("Неизвестный управляющий кадр")
        val message = JSONObject(String(frame.payload, Charsets.UTF_8))
        val mid = message.getLong("mid")
        if (mid <= lastHostMid) throw IOException("Нарушена последовательность управляющих сообщений")
        lastHostMid = mid
        return message
    }
    private fun expect(message: JSONObject, type: String) {
        if (message.has("err")) throw HostRejectedException(message.getString("err"), errorMessage(message.getString("err")))
        if (message.optString("t") != type) throw IOException("Ожидалось $type, получено ${message.optString("t")}")
    }
    private fun errorMessage(code: String): String = when (code) {
        "E_BUSY" -> "Компьютер уже занят другим сеансом"
        "E_NOT_READY", "E_NODEV" -> "Хост не смог подготовить виртуальный экран. Проверьте его на компьютере."
        "E_PAIR_TTL" -> "Время ввода кода истекло. Подключитесь снова."
        "E_PAIR_LOCKED", "E_AUTH_LOCKED" -> "Сопряжение временно заблокировано. Подождите минуту."
        "E_AUTH" -> "Доступ к компьютеру отозван"
        "E_INPUT" -> "Хост отклонил событие ввода"
        else -> "Ошибка хоста: $code"
    }
    private fun readable(error: Exception): String = when (error) {
        is javax.net.ssl.SSLException -> "Не удалось проверить защищённое соединение: ${error.message}"
        is java.net.ConnectException -> "Нет подключения к хосту. Проверьте адрес, запуск хоста и частную сеть Windows."
        is java.io.EOFException -> "Компьютер завершил сеанс. Можно подключиться снова."
        else -> error.message ?: error.javaClass.simpleName
    }

    fun submitPin(code: String) { if (code.matches(Regex("[0-9]{6}"))) pin?.complete(code) }
    fun surfaceCreated(surface: Surface) {
        activeSurface = surface
        surfaceVersion.incrementAndGet()
        diagnostics.record("SURFACE_CREATED")
    }
    fun surfaceDestroyed(surface: Surface) {
        if (activeSurface === surface) activeSurface = null
        diagnostics.record("SURFACE_DESTROYED")
    }
    private suspend fun awaitSurface(): Surface = withTimeout(5000) {
        var candidate = activeSurface
        while (candidate == null || !candidate.isValid) {
            delay(16)
            candidate = activeSurface
        }
        candidate
    }
    fun disconnect() {
        synchronized(lifecycleLock) {
            intentional = true
            automatic = false
            preferences.edit().putBoolean("reconnect_enabled", false).apply()
        }
        stop()
    }
    private fun stop() {
        intentional = true
        activeSurface = null
        val connection = job
        if (connection == null || connection.isCompleted) {
            mutableState.value = ClientState(message = "Отключено. Можно подключиться снова.")
            return
        }
        mutableState.update { it.copy(phase = Phase.DISCONNECTING, message = "Отключение…") }
        connection.cancel()
        pin?.cancel()
        mediaReceiver?.close(); mediaReceiver = null
        val detached = detachSockets()
        scope.launch { closeSockets(detached) }
    }
    fun forget(endpoint: Endpoint) { disconnect(); store.remove(endpoint) }
    private fun send(command: JSONObject) {
        if (state.value.phase != Phase.STREAMING) return
        val channel = outgoing ?: return
        if (!channel.trySend(command).isSuccess) {
            closeSockets() // Never leave an input release silently dropped behind a full queue.
        }
    }
    fun touch(action: String, x: Float, y: Float) {
        if (action == "move") {
            val now = SystemClock.elapsedRealtime()
            if (now - lastMove < 8) return
            lastMove = now
        }
        send(message("input").put("ev", JSONArray().put(JSONObject().put("k", "touch")
            .put("action", action).put("id", 0).put("x", x.coerceIn(0f, 1f).toDouble()).put("y", y.coerceIn(0f, 1f).toDouble()))))
    }
    fun key(vk: Int, down: Boolean) {
        if (vk !in 1..254) return
        send(message("input").put("ev", JSONArray().put(JSONObject().put("k", "key").put("vk", vk).put("action", if (down) "down" else "up"))))
    }
    fun tapKey(vk: Int) { key(vk, true); key(vk, false) }
    fun rightClick() {
        send(message("input").put("ev", JSONArray().put(JSONObject().put("k", "button").put("btn", "right").put("action", "down"))
            .put(JSONObject().put("k", "button").put("btn", "right").put("action", "up"))))
    }
    fun scroll(dx: Float, dy: Float) {
        send(message("input").put("ev", JSONArray().put(JSONObject().put("k", "scroll").put("dx", dx.coerceIn(-1f, 1f).toDouble()).put("dy", dy.coerceIn(-1f, 1f).toDouble()))))
    }
    fun rotate() {
        val state = state.value
        resolution(VideoMode(state.height, state.width))
    }
    fun resolution(mode: VideoMode) {
        if (!VideoDecoder.supportsSize(mode.width, mode.height)) {
            desiredMode = VideoMode(state.value.width, state.value.height)
            val notice = "Планшет не поддерживает H.264 ${mode.width}×${mode.height}. Сохранено текущее разрешение."
            diagnostics.record("MODE_UNSUPPORTED size=${mode.width}x${mode.height}")
            mutableState.update { it.copy(changingMode = false, notice = notice) }
            return
        }
        desiredMode = mode
        if (state.value.phase == Phase.STREAMING) {
            mutableState.update { it.copy(changingMode = true, notice = "") }
            diagnostics.record("MODE_REQUEST size=${mode.width}x${mode.height}")
            send(message("mode_request").put("w", mode.width).put("h", mode.height).put("refresh", 60))
        }
    }
    fun quality(kbps: Int, fps: Int) { send(message("quality").put("max_bitrate_kbps", kbps).put("max_fps", fps).put("codec", "h264")) }
    fun setQuality(mode: String) {
        qualityMode = mode
        val low = mode == "low"
        send(message("quality").put("max_bitrate_kbps", if (low) 4000 else 12000).put("max_fps", if (low) 20 else 30)
            .put("codec", "h264").put("automatic", mode == "auto"))
    }
    fun overlay(left: Double, top: Double, right: Double, bottom: Double, modal: Boolean) {
        val next = message("ui_layout").put("left", left).put("top", top).put("right", right).put("bottom", bottom).put("modal", modal)
        if (overlayLayout?.toString() != next.toString()) { overlayLayout = next; if (remoteUiSupported) send(JSONObject(next.toString())) }
    }
    fun requestKeyframe() {
        val now = SystemClock.elapsedRealtime()
        if (now - lastKeyframeRequest < 500) return
        lastKeyframeRequest = now
        send(message("cmd").put("name", "keyframe"))
    }
    override fun close() {
        pause()
        scope.launch { job?.join(); scope.cancel() }
    }
}
