package dev.andromon.client

import android.app.AlertDialog
import android.content.*
import android.graphics.Color
import android.graphics.Paint
import android.net.ConnectivityManager
import android.net.wifi.WifiManager
import android.os.Build
import android.provider.Settings
import android.text.*
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.widget.*
import dev.andromon.core.*

/** List-first, bounded controls; the native editor owns Android 6 IME input. */
class ConnectionPane(context: Context, private val client: SessionClient, initialMode: ConnectionMode,
                     private val connect: (Endpoint, VideoMode) -> Unit,
                     private val transportChanged: (ConnectionMode) -> Unit,
                     private val refresh: () -> Unit,
                     private val themeChanged: () -> Unit) : ScrollView(context) {
    private val ui = AppUi(context)
    private val updates = AppUpdates(ui)
    private val preferences = context.getSharedPreferences("ui", Context.MODE_PRIVATE)
    private val streamPreferences = context.getSharedPreferences("stream_overlay", Context.MODE_PRIVATE)
    private var transport = initialMode
    private var address = preferences.getString("address:${initialMode.name}", preferences.getString("address", "")) ?: ""
    private var selected = VideoMode.saved(preferences.getInt("mode_w", 1280), preferences.getInt("mode_h", 800))
    private var knownHosts = emptyList<Host>()
    private var searchStatus = "Поиск компьютеров…"
    private var selectedHost: Host? = null
    private var state = ClientState()
    private lateinit var message: TextView
    private lateinit var error: TextView
    private lateinit var search: TextView
    private lateinit var selectedLabel: TextView
    private lateinit var hostList: LinearLayout
    private lateinit var controls: LinearLayout
    private lateinit var hint: TextView
    private lateinit var networkProblem: TextView
    private lateinit var networkStatus: TextView
    private lateinit var notice: LinearLayout
    private lateinit var usbSettings: Button
    private lateinit var wifiSettings: Button
    private lateinit var usbDeveloperSettings: Button
    private lateinit var resolution: Button
    private lateinit var quality: Button
    private lateinit var connectButton: Button
    private lateinit var progress: ProgressBar
    private lateinit var cancel: Button
    private var editor: AddressInput? = null
    private var pairing: AlertDialog? = null
    private var pin: EditText? = null
    private var pinProblem = ""
    private var settings: AlertDialog? = null
    private var registered = false
    private val networkReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) { updateHint() }
    }

    init {
        isFillViewport = true
        if (Build.VERSION.SDK_INT >= 30) setOnApplyWindowInsetsListener { _, insets ->
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            setPadding(bars.left, bars.top, bars.right, bars.bottom); insets
        }
        build()
    }
    @Suppress("DEPRECATION")
    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        val filter = IntentFilter(WifiManager.WIFI_STATE_CHANGED_ACTION).apply {
            addAction(WifiManager.NETWORK_STATE_CHANGED_ACTION); addAction(ConnectivityManager.CONNECTIVITY_ACTION)
        }
        if (Build.VERSION.SDK_INT >= 33) context.registerReceiver(networkReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        else context.registerReceiver(networkReceiver, filter)
        registered = true; updateHint()
    }
    override fun onDetachedFromWindow() {
        if (registered) { context.unregisterReceiver(networkReceiver); registered = false }
        super.onDetachedFromWindow()
    }

    private fun build() {
        removeAllViews(); setBackgroundColor(ui.bg)
        val outer = ui.column(); addView(outer, LayoutParams(-1, -2))
        outer.addView(ui.row().apply {
            setPadding(ui.dp(20), ui.dp(8), ui.dp(12), ui.dp(8))
            addView(ui.iconView(R.drawable.ic_devices), LinearLayout.LayoutParams(ui.dp(24), ui.dp(24)).apply { marginEnd = ui.dp(10) })
            addView(ui.text("Andromon", 20f, bold = true), LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.iconButton("Переключить светлую и тёмную тему", if (ui.dark) R.drawable.ic_sun else R.drawable.ic_moon) { changeTheme(!ui.dark, false) })
            addView(ui.iconButton("Настройки приложения", R.drawable.ic_settings) { applicationSettings() })
        })
        outer.addView(ui.divider())
        val frame = FrameLayout(context).apply { setPadding(ui.dp(16), ui.dp(20), ui.dp(16), ui.dp(20)) }
        val content = object : LinearLayout(context) {
            init { orientation = VERTICAL }
            override fun onMeasure(w: Int, h: Int) {
                super.onMeasure(MeasureSpec.makeMeasureSpec(minOf(MeasureSpec.getSize(w), ui.dp(520)), MeasureSpec.EXACTLY), h)
            }
        }
        frame.addView(content, FrameLayout.LayoutParams(-1, -2, Gravity.TOP or Gravity.CENTER_HORIZONTAL)); outer.addView(frame)
        controls = ui.column()
        controls.addView(ui.row().apply {
            addView(transportButton(ConnectionMode.WIFI, "Wi-Fi", R.drawable.ic_wifi), LinearLayout.LayoutParams(ui.dp(104), ui.dp(48)).apply { marginEnd = ui.dp(8) })
            addView(transportButton(ConnectionMode.USB, "USB", R.drawable.ic_usb), LinearLayout.LayoutParams(ui.dp(104), ui.dp(48)))
        })
        networkStatus = ui.text("", 12f, true)
        controls.addView(networkStatus, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8); bottomMargin = ui.dp(16) })
        notice = ui.column().apply { setPadding(ui.dp(14), ui.dp(12), ui.dp(14), ui.dp(12)); background = ui.shape() }
        networkProblem = ui.text("", bold = true); hint = ui.text("", 13f, true)
        notice.addView(networkProblem)
        notice.addView(hint, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
        wifiSettings = ui.button("Настройки Wi-Fi", R.drawable.ic_wifi) { openWifiSettings() }
        usbSettings = ui.button("Настройки USB-модема", R.drawable.ic_usb) { openSettings(false) }
        usbDeveloperSettings = ui.button("Настройки RNDIS", R.drawable.ic_settings) { openSettings(true) }
        for (button in listOf(wifiSettings, usbDeveloperSettings, usbSettings)) notice.addView(button, LinearLayout.LayoutParams(-2, -2).apply { topMargin = ui.dp(8) })
        controls.addView(notice, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(16) })
        controls.addView(ui.row().apply {
            addView(ui.text("Доступные компьютеры", bold = true), LinearLayout.LayoutParams(0, -2, 1f))
            addView(ui.button("По IP", plain = true) { manualAddress() })
        })
        hostList = ui.column(); controls.addView(hostList)
        search = ui.text(searchStatus, 12f, true)
        controls.addView(search, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
        selectedLabel = ui.text("", 12f, true)
        controls.addView(selectedLabel, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
        controls.addView(ui.space(12))
        resolution = ui.button(selected.label, R.drawable.ic_chevron_down) { resolution() }
        quality = ui.button(qualityLabel(), R.drawable.ic_chevron_down) { quality() }
        controls.addView(ui.row().apply {
            addView(field("Разрешение", resolution), LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = ui.dp(10) })
            addView(field("Качество", quality), LinearLayout.LayoutParams(0, -2, 1f))
        })
        error = ui.text("").apply { setTextColor(ui.problem) }
        controls.addView(error, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
        val actions = ui.row()
        actions.addView(ui.button("Обновить", R.drawable.ic_refresh, plain = true) { refresh() })
        actions.addView(ui.iconButton("Удалить сопряжение", R.drawable.ic_trash) { forget() })
        connectButton = ui.button("Подключить", R.drawable.ic_arrow_right, primary = true) { submit() }
        controls.addView(ui.actions(actions, connectButton), LinearLayout.LayoutParams(-1, -2))
        message = ui.text("")
        progress = ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal).apply {
            isIndeterminate = true; indeterminateTintList = android.content.res.ColorStateList.valueOf(ui.fg)
        }
        cancel = ui.button("Отменить", plain = true) { client.disconnect() }
        content.addView(message, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(12) })
        content.addView(progress); content.addView(cancel, LinearLayout.LayoutParams(-2, -2)); content.addView(controls)
        content.addView(ui.row().apply {
            setPadding(0, ui.dp(24), 0, 0)
            addView(ui.text("Android-клиент", 12f, true), LinearLayout.LayoutParams(0, -2, 1f)); addView(ui.text("v${BuildConfig.VERSION_NAME}", 12f, true))
        })
        renderHosts(); updateHint(); update(state)
    }
    private fun field(title: String, control: View) = ui.column().apply {
        addView(ui.text(title, 12f, true), LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = ui.dp(6) }); addView(control, LinearLayout.LayoutParams(-1, -2))
    }
    private fun transportButton(mode: ConnectionMode, title: String, resource: Int) = ui.button(title, resource, primary = mode == transport) {
        if (mode != transport) {
            preferences.edit().putString("address:${transport.name}", address).putString("transport", mode.name).apply()
            transport = mode; address = preferences.getString("address:${mode.name}", "") ?: ""
            selectedHost = null; knownHosts = emptyList(); build(); transportChanged(mode)
        }
    }.apply { isSelected = mode == transport; contentDescription = "$title${if (mode == transport) ", выбрано" else ""}" }

    fun hosts(values: Collection<Host>, status: String) { knownHosts = values.toList(); searchStatus = status; renderHosts(); updateHint() }
    private fun renderHosts() {
        hostList.removeAllViews()
        selectedHost = knownHosts.firstOrNull { it.endpoint.toString() == address } ?: selectedHost?.let { old -> knownHosts.firstOrNull { it.id == old.id } }
        if (selectedHost == null && address.isBlank()) knownHosts.firstOrNull()?.let { selectedHost = it; address = it.endpoint.toString() }
        for (host in knownHosts) {
            val chosen = host.id == selectedHost?.id
            val entry = ui.row().apply {
                setPadding(ui.dp(14), ui.dp(12), ui.dp(10), ui.dp(12)); minimumHeight = ui.dp(76)
                background = ui.touch(ui.surface, if (chosen) ui.fg else ui.border)
                addView(ui.iconView(R.drawable.ic_device_desktop_check), LinearLayout.LayoutParams(ui.dp(24), ui.dp(24)).apply { marginEnd = ui.dp(12) })
                addView(ui.column().apply {
                    addView(ui.text(host.name, 16f, bold = true))
                    addView(ui.text("${host.endpoint} · ${if (host.driver) "VDD готов" else "Проверьте VDD на ПК"}", 12f, true), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(4) })
                }, LinearLayout.LayoutParams(0, -2, 1f))
                if (chosen) addView(ui.iconView(R.drawable.ic_chevron_right), LinearLayout.LayoutParams(ui.dp(20), ui.dp(20)))
                isClickable = true; isFocusable = true; isSelected = chosen
                contentDescription = "${host.name}, ${host.endpoint}${if (chosen) ", выбрано" else ""}"
                setOnClickListener { address = host.endpoint.toString(); selectedHost = host; error.text = ""; renderHosts(); updateHint() }
            }
            hostList.addView(entry, LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(8) })
        }
        search.text = searchStatus
        selectedLabel.text = if (address.isNotBlank() && selectedHost == null) "Выбран адрес: $address" else ""
        selectedLabel.visibility = if (selectedLabel.text.isEmpty()) GONE else VISIBLE
    }
    fun update(value: ClientState) {
        state = value
        val busy = value.phase in listOf(Phase.WAITING, Phase.CONNECTING, Phase.PAIRING, Phase.DISCONNECTING)
        message.text = value.message; message.setTextColor(if (value.phase == Phase.ERROR) ui.problem else ui.fg)
        message.visibility = if (busy || value.phase == Phase.ERROR) VISIBLE else GONE
        controls.visibility = if (busy) GONE else VISIBLE
        progress.visibility = if (busy) VISIBLE else GONE
        cancel.visibility = if (busy && value.phase != Phase.DISCONNECTING) VISIBLE else GONE
        if (value.phase == Phase.PAIRING) pairing(value) else { pairing?.dismiss(); pairing = null; pin = null; pinProblem = "" }
    }
    private fun submit(endpoint: Endpoint? = null) {
        try {
            if (transport == ConnectionMode.WIFI && wifiProblem() != null) { error.text = wifiProblem(); updateHint(); return }
            val target = endpoint ?: selectedHost?.endpoint ?: Endpoint.parse(address)
            address = target.toString(); editor?.update(address, false)
            preferences.edit().putString("address", address).putString("address:${transport.name}", address).apply()
            error.text = ""; settings?.dismiss(); settings = null; editor = null; connect(target, selected)
        } catch (problem: IllegalArgumentException) { error.text = problem.message; editor?.update(address, true) }
    }
    private fun manualAddress() {
        settings?.dismiss()
        var draft = address
        settings = ui.modal("Подключение по IP", width = 380, done = false) { body, window ->
            val problem = ui.text("").apply { setTextColor(ui.problem) }
            val input = AddressInput(context, { draft = it; problem.text = "" }, { submitManual(window, problem, draft) })
            editor = input; input.update(address, false); input.restyle(ui)
            body.addView(input, LinearLayout.LayoutParams(-1, ui.dp(56)))
            body.addView(ui.text("Адрес показан в окне Andromon Host.", 12f, true), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(12) }); body.addView(problem)
            body.addView(ui.row().apply {
                gravity = Gravity.END; setPadding(0, ui.dp(16), 0, 0)
                addView(ui.button("Отмена", plain = true) { window.dismiss() }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) })
                addView(ui.button("Подключить", R.drawable.ic_arrow_right, primary = true) { submitManual(window, problem, draft) })
            })
        }
        settings?.setOnDismissListener { editor = null; renderHosts(); updateHint() }
    }
    private fun submitManual(window: AlertDialog, problem: TextView, value: String) {
        try {
            val endpoint = Endpoint.parse(value)
            val wifi = if (transport == ConnectionMode.WIFI) wifiProblem() else null
            if (wifi != null) { problem.text = wifi; return }
            address = endpoint.toString(); selectedHost = null; window.dismiss(); submit(endpoint)
        } catch (error: IllegalArgumentException) { problem.text = error.message; editor?.update(value, true) }
    }
    private fun updateHint() {
        val isUsb = transport == ConnectionMode.USB
        val links = try { NetworkLinks.current(transport) } catch (_: java.net.SocketException) { emptyList() }
        val problem = if (isUsb) null else wifiProblem()
        val legacyLenovo = Build.VERSION.SDK_INT <= 25 && (Build.MANUFACTURER.contains("lenovo", true) || Build.MODEL.startsWith("Lenovo", true))
        val missing = isUsb && links.isEmpty()
        notice.visibility = if (missing || problem != null) VISIBLE else GONE
        networkProblem.text = problem ?: "USB-сеть не найдена"
        networkProblem.setCompoundDrawablesRelative(ui.icon(if (isUsb) R.drawable.ic_usb else R.drawable.ic_wifi_off), null, null, null)
        networkProblem.compoundDrawablePadding = ui.dp(8)
        hint.text = if (!isUsb) "Включите Wi-Fi и подключитесь к той же локальной сети, что и ПК."
            else if (legacyLenovo) "Lenovo · Android ${Build.VERSION.RELEASE}\n\n1. Подключите USB-кабель и оставьте его подключённым.\n2. Для разработчиков → Конфигурация USB → RNDIS (USB Ethernet).\n3. Включите «USB-модем» в настройках модема.\n\nПосле переподключения кабеля подготовку может потребоваться повторить. Интернет и ADB не нужны."
            else "1. Подключите USB-кабель с передачей данных.\n2. В настройках «Точка доступа и модем / USB» включите «USB-модем» или USB Ethernet. Названия зависят от прошивки.\n\nAndroid не разрешает приложению включать USB-модем автоматически. Интернет и ADB не нужны."
        wifiSettings.visibility = if (problem != null) VISIBLE else GONE
        usbSettings.visibility = if (missing) VISIBLE else GONE
        usbDeveloperSettings.visibility = if (missing && legacyLenovo) VISIBLE else GONE
        networkStatus.text = when {
            problem != null -> "Wi-Fi недоступен"
            missing -> "Ожидание USB-сети"
            else -> "${if (isUsb) "USB-сеть" else "Локальная сеть"} · ${links.joinToString { it.address.hostAddress ?: it.name }}"
        }
        hostList.visibility = if (missing || problem != null) GONE else VISIBLE
        connectButton.isEnabled = !missing && problem == null && address.isNotBlank()
        search.text = if (missing || problem != null) "Поиск продолжится после подключения сети." else searchStatus
        resolution.text = selected.label; quality.text = qualityLabel()
    }
    @Suppress("DEPRECATION")
    private fun wifiProblem(): String? {
        val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        if (!wifi.isWifiEnabled) return "Wi-Fi на планшете выключен"
        val links = try { NetworkLinks.current(ConnectionMode.WIFI) } catch (_: java.net.SocketException) { emptyList() }
        return if (links.isEmpty()) "Wi-Fi включён, но сеть не подключена" else null
    }
    private fun openWifiSettings() {
        try { context.startActivity(Intent(Settings.ACTION_WIFI_SETTINGS)) }
        catch (_: ActivityNotFoundException) { error.text = "Откройте настройки Wi-Fi вручную." }
    }
    private fun openSettings(developer: Boolean) {
        val candidates = if (developer) listOf(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS), Intent(Settings.ACTION_SETTINGS))
            else listOf(Intent("android.settings.TETHER_SETTINGS"), Intent().setClassName("com.android.settings", "com.android.settings.Settings\$TetherSettingsActivity"), Intent(Settings.ACTION_WIRELESS_SETTINGS), Intent(Settings.ACTION_SETTINGS))
        for (intent in candidates) {
            try { context.startActivity(intent); return } catch (_: ActivityNotFoundException) {} catch (_: SecurityException) {}
        }
        error.text = "Откройте системные настройки Android: USB / Режим модема."
    }
    private fun resolution() {
        settings?.dismiss()
        settings = ui.modal("Разрешение экрана") { body, _ ->
            val group = RadioGroup(context)
            for (mode in VideoMode.choices) group.addView(ui.radio(mode.label, mode == selected) {
                selected = mode; preferences.edit().putInt("mode_w", mode.width).putInt("mode_h", mode.height).apply(); updateHint()
            }.apply { id = View.generateViewId() })
            body.addView(group)
        }
    }
    private fun qualityLabel() = when (streamPreferences.getString("quality", "auto")) { "low" -> "Экономичное"; "high" -> "Высокое"; else -> "Автоматически" }
    private fun quality() {
        settings?.dismiss()
        settings = ui.modal("Качество") { body, _ ->
            val group = RadioGroup(context)
            for ((value, title) in listOf("auto" to "Автоматически", "low" to "Экономичное · 4 Мбит/с, 20 fps", "high" to "Высокое · 12 Мбит/с, 30 fps")) group.addView(ui.radio(title, streamPreferences.getString("quality", "auto") == value) {
                streamPreferences.edit().putString("quality", value).apply(); client.setQuality(value); updateHint()
            }.apply { id = View.generateViewId() })
            body.addView(group)
        }
    }
    private fun changeTheme(dark: Boolean, reopen: Boolean) { settings?.dismiss(); ui.theme(dark); themeChanged(); build(); if (reopen) applicationSettings() }
    private fun applicationSettings() {
        settings?.dismiss()
        settings = ui.modal("Настройки приложения") { body, _ ->
            body.addView(ui.text("Оформление", 12f, true))
            body.addView(ui.row().apply {
                setPadding(0, ui.dp(8), 0, ui.dp(12))
                addView(ui.button("Светлая", R.drawable.ic_sun, primary = !ui.dark) { changeTheme(false, true) }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) })
                addView(ui.button("Тёмная", R.drawable.ic_moon, primary = ui.dark) { changeTheme(true, true) })
            })
            body.addView(ui.check("Диагностические журналы", DiagnosticLog.isEnabled(context)) { checked ->
                try { DiagnosticLog.setEnabled(context, checked) } catch (problem: java.io.IOException) { Toast.makeText(context, problem.message, Toast.LENGTH_LONG).show(); applicationSettings() }
            })
            body.addView(ui.setting("Сопряжение с компьютером", selectedHost?.name ?: address.ifBlank { "Сначала выберите ПК" }, R.drawable.ic_trash) { forget() })
            body.addView(ui.text("Версия v${BuildConfig.VERSION_NAME}").apply {
                paintFlags = paintFlags or Paint.UNDERLINE_TEXT_FLAG; minHeight = ui.dp(48); gravity = Gravity.CENTER_VERTICAL
                contentDescription = "Версия v${BuildConfig.VERSION_NAME}. Проверить обновления"
                background = ui.touch(Color.TRANSPARENT, Color.TRANSPARENT); isFocusable = true; setOnClickListener { updates.check(this) }
            }, LinearLayout.LayoutParams(-2, -2).apply { topMargin = ui.dp(12) })
        }
    }
    private fun pairing(value: ClientState) {
        if (pairing == null) {
            settings?.dismiss()
            pairing = ui.modal("Сопряжение с ${value.host}", width = 380, done = false, cancel = { client.disconnect() }) { body, window ->
                body.addView(ui.text("Введите шестизначный код из окна Andromon Host на компьютере.", secondary = true))
                pin = EditText(context).apply {
                    hint = "000000"; contentDescription = "Код сопряжения"; textSize = 24f; gravity = Gravity.CENTER
                    inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
                    filters = arrayOf(InputFilter.LengthFilter(6)); setSingleLine()
                    setTextColor(ui.fg); setHintTextColor(ui.muted); backgroundTintList = android.content.res.ColorStateList.valueOf(ui.border)
                }
                body.addView(pin, LinearLayout.LayoutParams(-1, ui.dp(56)).apply { topMargin = ui.dp(12) })
                val confirm = ui.button("Подключить", primary = true) { client.submitPin(pin?.text.toString()) }.apply { isEnabled = false }
                body.addView(ui.row().apply {
                    gravity = Gravity.END; setPadding(0, ui.dp(16), 0, 0)
                    addView(ui.button("Отмена", plain = true) { window.dismiss(); client.disconnect() }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) }); addView(confirm)
                })
                pin?.addTextChangedListener(object : TextWatcher {
                    override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                    override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) { confirm.isEnabled = s?.length == 6 }
                    override fun afterTextChanged(s: Editable?) {}
                })
            }
        }
        if (value.pinError != pinProblem) { pinProblem = value.pinError; pin?.setText(""); pin?.error = value.pinError.takeIf { it.isNotEmpty() } }
    }
    private fun forget() {
        settings?.dismiss()
        if (address.isBlank()) { Toast.makeText(context, "Сначала выберите компьютер или введите IP.", Toast.LENGTH_LONG).show(); return }
        settings = ui.modal("Забыть ${selectedHost?.name ?: address}?", done = false) { body, window ->
            body.addView(ui.text("Доверие к этому ПК будет удалено для Wi-Fi и USB. При следующем подключении потребуется новый код.", secondary = true))
            body.addView(ui.row().apply {
                gravity = Gravity.END; setPadding(0, ui.dp(16), 0, 0)
                addView(ui.button("Отмена", plain = true) { window.dismiss() }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) })
                addView(ui.button("Забыть ПК", R.drawable.ic_trash) {
                    try { client.forget(Endpoint.parse(address)); error.text = "Доверие удалено. Можно выполнить новое сопряжение."; window.dismiss() }
                    catch (problem: Exception) { error.text = problem.message ?: "Не удалось прочитать хранилище доверия"; window.dismiss() }
                })
            })
        }
    }
    fun close() { pairing?.dismiss(); settings?.dismiss(); pairing = null; settings = null; updates.close() }
}
