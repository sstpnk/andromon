package dev.andromon.client

import android.app.Activity
import android.os.Build
import android.os.Bundle
import android.view.KeyEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import dev.andromon.core.*
import kotlinx.coroutines.*

class MainActivity : Activity() {
    private val uiScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var client: SessionClient
    private lateinit var discovery: Discovery
    private val hosts = linkedMapOf<String, Host>()
    private var searchStatus = "Поиск компьютеров в локальной сети…"
    private var foreground = false
    private var connectionMode = ConnectionMode.WIFI
    private var connection: ConnectionPane? = null
    private var stream: StreamPane? = null
    private var phase: Phase? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        client = SessionClient(this)
        val preferences = getSharedPreferences("ui", MODE_PRIVATE)
        val key = if (preferences.getBoolean("reconnect_enabled", false)) "reconnect_transport" else "transport"
        connectionMode = if (preferences.getString(key, "WIFI") == "USB") ConnectionMode.USB else ConnectionMode.WIFI
        discovery = Discovery(this, uiScope, { host ->
            client.discovered(host)
            hosts[host.id] = host
            searchStatus = "Найдено компьютеров: ${hosts.size}"
            connection?.hosts(hosts.values, searchStatus)
        }, { searchStatus = it; connection?.hosts(hosts.values, it) })
        discovery.mode = connectionMode
        uiScope.launch { client.state.collect { render(it) } }
    }

    private fun render(state: ClientState) {
        if (phase != state.phase) {
            applyWindowState(state.phase == Phase.STREAMING)
            if (state.phase in listOf(Phase.IDLE, Phase.WAITING, Phase.ERROR) && foreground) discovery.start() else discovery.stop()
            phase = state.phase
        }
        if (state.phase == Phase.STREAMING) {
            if (stream == null) {
                connection?.close(); connection = null
                stream = StreamPane(this, client) { mode ->
                    getSharedPreferences("ui", MODE_PRIVATE).edit().putInt("mode_w", mode.width).putInt("mode_h", mode.height).apply()
                }
                setContentView(stream)
            }
            stream?.update(state)
        } else {
            if (connection == null) {
                stream = null
                connection = ConnectionPane(this, client, connectionMode, { endpoint, mode ->
                    currentFocus?.clearFocus()
                    (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).hideSoftInputFromWindow(window.decorView.windowToken, 0)
                    discovery.stop()
                    client.connect(endpoint.copy(connectionMode = connectionMode), mode.oriented(getSharedPreferences("stream_overlay", MODE_PRIVATE).getBoolean("portrait", false)))
                }, { mode -> connectionMode = mode; discovery.mode = mode; search() }, { search() }, { applyWindowState(false) })
                setContentView(connection)
                connection?.hosts(hosts.values, searchStatus)
            }
            connection?.update(state)
        }
    }

    private fun search() {
        hosts.clear(); searchStatus = "Поиск…"
        connection?.hosts(hosts.values, searchStatus)
        discovery.stop(); if (foreground) discovery.start()
    }

    override fun onStart() {
        super.onStart(); foreground = true
        if (client.state.value.phase in listOf(Phase.IDLE, Phase.WAITING, Phase.ERROR)) discovery.start()
        client.resume()
    }
    override fun onStop() { foreground = false; discovery.stop(); client.pause(); super.onStop() }
    override fun onDestroy() { connection?.close(); stream?.close(); client.close(); uiScope.cancel(); super.onDestroy() }

    @Suppress("DEPRECATION")
    private fun applyWindowState(streaming: Boolean) {
        val ui = AppUi(this)
        window.statusBarColor = ui.bg; window.navigationBarColor = ui.bg
        if (streaming) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON or WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_ALT_FOCUSABLE_IM)
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let { bars ->
                bars.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                if (streaming) bars.hide(WindowInsets.Type.systemBars()) else bars.show(WindowInsets.Type.systemBars())
                bars.setSystemBarsAppearance(if (!ui.dark && !streaming) WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS else 0,
                    WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS)
            }
        } else window.decorView.systemUiVisibility = if (streaming) View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or View.SYSTEM_UI_FLAG_FULLSCREEN or View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or View.SYSTEM_UI_FLAG_LAYOUT_STABLE or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
            else (if (!ui.dark) View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR else 0) or (if (!ui.dark && Build.VERSION.SDK_INT >= 26) View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR else 0)
    }
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && ::client.isInitialized && client.state.value.phase == Phase.STREAMING) applyWindowState(true)
    }
    @Suppress("DEPRECATION")
    override fun onBackPressed() {
        if (client.state.value.phase !in listOf(Phase.IDLE, Phase.ERROR)) client.disconnect() else super.onBackPressed()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean = remoteKey(event) || super.onKeyDown(keyCode, event)
    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean = remoteKey(event) || super.onKeyUp(keyCode, event)

    private fun remoteKey(event: KeyEvent): Boolean {
        if (client.state.value.phase != Phase.STREAMING) return false
        val vk = when (event.keyCode) {
            in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> event.keyCode - KeyEvent.KEYCODE_A + 65
            in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> event.keyCode - KeyEvent.KEYCODE_0 + 48
            KeyEvent.KEYCODE_ENTER -> 13; KeyEvent.KEYCODE_DEL -> 8; KeyEvent.KEYCODE_TAB -> 9
            KeyEvent.KEYCODE_SPACE -> 32; KeyEvent.KEYCODE_ESCAPE -> 27
            KeyEvent.KEYCODE_DPAD_LEFT -> 37; KeyEvent.KEYCODE_DPAD_UP -> 38
            KeyEvent.KEYCODE_DPAD_RIGHT -> 39; KeyEvent.KEYCODE_DPAD_DOWN -> 40
            KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT -> 17
            KeyEvent.KEYCODE_SHIFT_LEFT, KeyEvent.KEYCODE_SHIFT_RIGHT -> 16
            KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_ALT_RIGHT -> 18
            KeyEvent.KEYCODE_MOVE_HOME -> 36; KeyEvent.KEYCODE_MOVE_END -> 35
            KeyEvent.KEYCODE_PAGE_UP -> 33; KeyEvent.KEYCODE_PAGE_DOWN -> 34
            KeyEvent.KEYCODE_FORWARD_DEL -> 46
            else -> return false
        }
        if (event.action == KeyEvent.ACTION_DOWN || event.action == KeyEvent.ACTION_UP) client.key(vk, event.action == KeyEvent.ACTION_DOWN)
        return true
    }
}
