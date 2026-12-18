package dev.andromon.client

import android.app.AlertDialog
import android.content.Context
import android.graphics.Color
import android.os.Build
import android.text.Editable
import android.text.InputFilter
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.WindowInsets
import android.widget.*
import dev.andromon.core.*

/** Platform widgets keep the connection screen small and preserve the Android 6 editor. */
class ConnectionPane(context: Context, private val client: SessionClient, initialMode: ConnectionMode,
                     private val connect: (Endpoint, VideoMode) -> Unit,
                     private val transportChanged: (ConnectionMode) -> Unit,
                     refresh: () -> Unit) : ScrollView(context) {
    private val preferences = context.getSharedPreferences("ui", Context.MODE_PRIVATE)
    private var transport = initialMode
    private var address = preferences.getString("address", "") ?: ""
    private var selected = VideoMode.saved(preferences.getInt("mode_w", 1280), preferences.getInt("mode_h", 800))
    private val message = label("")
    private val error = label("").apply { setTextColor(0xffffb4ab.toInt()) }
    private val search = label("")
    private val hostList = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
    private val controls = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
    private val progress = ProgressBar(context, null, android.R.attr.progressBarStyleHorizontal).apply { isIndeterminate = true }
    private val cancel = button("Отмена") { client.disconnect() }
    private val hint = label("")
    private val resolution = button("") { resolution() }
    private val editor = AddressInput(context, { address = it; error.text = "" }, { submit() })
    private val logging = CheckBox(context).apply { text = "Диагностические журналы"; isChecked = DiagnosticLog.isEnabled(context) }
    private var pairing: AlertDialog? = null
    private var pin: EditText? = null
    private var pinProblem = ""
    private var settings: AlertDialog? = null

    init {
        isFillViewport = true
        if (Build.VERSION.SDK_INT >= 30) setOnApplyWindowInsetsListener { _, insets ->
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }
        setBackgroundColor(0xff10212a.toInt())
        val body = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL; setPadding(dp(24), dp(16), dp(24), dp(24)) }
        addView(body, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.WRAP_CONTENT))
        body.addView(label("Andromon", 30f))
        body.addView(label("Планшет как второй экран Windows", 19f))
        body.addView(message)
        body.addView(logging)
        logging.setOnClickListener {
            try { DiagnosticLog.setEnabled(context, logging.isChecked) }
            catch (problem: java.io.IOException) { logging.isChecked = !logging.isChecked; error.text = problem.message }
        }
        body.addView(progress); body.addView(cancel); body.addView(controls)
        controls.addView(RadioGroup(context).apply {
            orientation = RadioGroup.HORIZONTAL
            for ((mode, title) in listOf(ConnectionMode.WIFI to "Wi-Fi", ConnectionMode.USB to "USB")) {
                addView(RadioButton(context).apply {
                    id = View.generateViewId(); text = title; isChecked = mode == transport
                    setOnClickListener { if (mode != transport) {
                        preferences.edit().putString("address:${transport.name}", address).putString("transport", mode.name).apply()
                        transport = mode; address = preferences.getString("address:${mode.name}", "") ?: ""
                        editor.update(address, false); this@ConnectionPane.error.text = ""; updateHint(); transportChanged(mode)
                    } }
                })
            }
        })
        controls.addView(LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(editor, LinearLayout.LayoutParams(0, dp(56), 1f))
            addView(button("Подключить") { submit() })
        })
        editor.update(address, false)
        controls.addView(error); controls.addView(hint); controls.addView(resolution)
        controls.addView(LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(search, LinearLayout.LayoutParams(0, LayoutParams.WRAP_CONTENT, 1f))
            addView(button("Обновить", refresh))
        })
        controls.addView(hostList)
        controls.addView(button("Удалить доверие к этому ПК") { forget() })
        controls.addView(label("Версия ${BuildConfig.VERSION_NAME}", 12f))
        updateHint()
    }

    fun hosts(values: Collection<Host>, status: String) {
        search.text = status
        hostList.removeAllViews()
        for (host in values) hostList.addView(button("${host.name}\n${host.endpoint} · ${if (host.driver) "виртуальный экран доступен" else "проверьте VDD на ПК"}") { submit(host.endpoint) })
    }

    fun update(value: ClientState) {
        message.text = value.message
        message.setTextColor(if (value.phase == Phase.ERROR) 0xffffb4ab.toInt() else Color.WHITE)
        val busy = value.phase in listOf(Phase.WAITING, Phase.CONNECTING, Phase.PAIRING, Phase.DISCONNECTING)
        controls.visibility = if (busy) View.GONE else View.VISIBLE
        progress.visibility = if (busy) View.VISIBLE else View.GONE
        cancel.visibility = if (busy && value.phase != Phase.DISCONNECTING) View.VISIBLE else View.GONE
        if (value.phase == Phase.PAIRING) pairing(value) else { pairing?.dismiss(); pairing = null; pin = null; pinProblem = "" }
    }

    private fun submit(endpoint: Endpoint? = null) {
        try {
            val target = endpoint ?: Endpoint.parse(address)
            address = target.toString(); editor.update(address, false)
            preferences.edit().putString("address", address).putString("address:${transport.name}", address).apply()
            error.text = ""; connect(target, selected)
        } catch (problem: IllegalArgumentException) { error.text = problem.message; editor.update(address, true) }
    }

    private fun updateHint() {
        hint.text = if (transport == ConnectionMode.USB) "Подключите кабель, включите USB-модем на планшете и выберите USB в хосте. Интернет и отладка ADB не нужны."
            else "Компьютер и планшет должны быть в одной локальной сети. Запустите Andromon Host на ПК."
        resolution.text = "Разрешение: ${selected.label}"
    }

    private fun resolution() {
        val choices = VideoMode.choices
        settings?.dismiss()
        settings = AlertDialog.Builder(context).setTitle("Разрешение экрана Windows")
            .setSingleChoiceItems(choices.map { it.label + if (it == VideoMode.default) " · рекомендуется" else "" }.toTypedArray(), choices.indexOf(selected)) { _, index ->
                selected = choices[index]
                preferences.edit().putInt("mode_w", selected.width).putInt("mode_h", selected.height).apply()
                updateHint()
            }.setPositiveButton("Готово", null).show()
    }

    private fun pairing(value: ClientState) {
        if (pairing == null) {
            settings?.dismiss()
            pin = EditText(context).apply {
                hint = "Код сопряжения"; contentDescription = hint
                inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
                filters = arrayOf(InputFilter.LengthFilter(6)); setSingleLine()
            }
            val body = LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL; setPadding(dp(24), dp(8), dp(24), dp(8))
                addView(label("Посмотрите шестизначный код в окне Andromon Host на компьютере ${value.host}.")); addView(pin)
            }
            pairing = AlertDialog.Builder(context).setTitle("Код с компьютера").setView(body)
                .setPositiveButton("Подтвердить", null).setNegativeButton("Отмена") { _, _ -> client.disconnect() }
                .setOnCancelListener { client.disconnect() }.show().apply {
                    val confirm = getButton(AlertDialog.BUTTON_POSITIVE)
                    confirm.isEnabled = false
                    confirm.setOnClickListener { client.submitPin(pin?.text.toString()) }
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
        if (address.isBlank()) return
        settings?.dismiss()
        settings = AlertDialog.Builder(context).setTitle("Удалить доверие?")
            .setMessage("Доверие к этому компьютеру будет удалено для Wi-Fi и USB. Для подключения к $address потребуется новый код. Изменённый ключ компьютера следует принимать только после проверки на самом ПК.")
            .setPositiveButton("Удалить") { _, _ ->
                try { client.forget(Endpoint.parse(address)); error.text = "Доверие удалено. Можно выполнить новое сопряжение." }
                catch (problem: IllegalArgumentException) { error.text = problem.message }
                catch (problem: java.io.IOException) { error.text = problem.message }
                catch (problem: java.security.GeneralSecurityException) { error.text = problem.message ?: "Не удалось прочитать хранилище доверия" }
                catch (problem: org.json.JSONException) { error.text = problem.message ?: "Хранилище доверия повреждено" }
            }.setNegativeButton("Отмена", null).show()
    }

    fun close() { pairing?.dismiss(); settings?.dismiss(); pairing = null; settings = null }
    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
    private fun label(value: String, size: Float = 16f) = TextView(context).apply { text = value; textSize = size; setTextColor(Color.WHITE); setPadding(0, dp(6), 0, dp(6)) }
    private fun button(value: String, action: () -> Unit) = Button(context).apply { text = value; isAllCaps = false; minHeight = dp(48); setOnClickListener { action() } }
}
