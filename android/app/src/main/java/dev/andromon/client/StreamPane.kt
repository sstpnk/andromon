package dev.andromon.client

import android.app.AlertDialog
import android.content.Context
import android.graphics.Color
import android.graphics.Rect
import android.graphics.Typeface
import android.text.SpannableStringBuilder
import android.text.Spanned
import android.text.TextUtils
import android.text.style.ForegroundColorSpan
import android.text.style.RelativeSizeSpan
import android.text.style.StyleSpan
import android.view.*
import android.widget.*
import dev.andromon.core.*
import kotlin.math.min

/** Video always fills the available surface; local controls stay above it. */
class StreamPane(context: Context, private val client: SessionClient, private val selected: (VideoMode) -> Unit) : FrameLayout(context) {
    private val ui = AppUi(context)
    private val video = VideoPane(context, client)
    private val toolbar = ui.row()
    private val status = ui.text("")
    private val preferences = context.getSharedPreferences("stream_overlay", Context.MODE_PRIVATE)
    private val size = ui.dp(48)
    private val margin = ui.dp(12)
    private var state = ClientState()
    private var popup: PopupWindow? = null
    private var dialog: AlertDialog? = null
    private var trackpad = preferences.getBoolean("trackpad", false)
    private val bounds get() = Rect(0, 0, width, height)

    init {
        addView(video, LayoutParams(-1, -1))
        toolbar.isClickable = true; toolbar.background = ui.shape(radius = 7)
        toolbar.addView(ui.iconButton("Открыть меню сеанса", R.drawable.ic_menu_2) { openMenu() }, LinearLayout.LayoutParams(size, size))
        status.isSingleLine = true; status.ellipsize = TextUtils.TruncateAt.END
        status.gravity = Gravity.CENTER_VERTICAL; status.setPadding(0, 0, margin, 0)
        toolbar.addView(status, LinearLayout.LayoutParams(-2, size))
        addView(toolbar, LayoutParams(-2, size))
    }
    override fun onDetachedFromWindow() { close(); super.onDetachedFromWindow() }
    fun close() { popup?.dismiss(); popup = null; dialog?.dismiss(); dialog = null }

    fun update(value: ClientState) {
        if (value.notice.isNotEmpty() && value.notice != state.notice) Toast.makeText(context, value.notice, Toast.LENGTH_LONG).show()
        state = value; video.trackpad = trackpad; video.videoSize(value.width, value.height)
        updateDetails(); post { position() }
    }
    private fun updateDetails() {
        val name = state.host.ifBlank { "ПК" }
        status.text = SpannableStringBuilder(name).apply {
            setSpan(StyleSpan(Typeface.BOLD), 0, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            if (preferences.getBoolean("details", true)) {
                val start = length
                append("   ${state.width}×${state.height} · ${state.fps} fps · ${state.mediaTransport}")
                setSpan(ForegroundColorSpan(ui.muted), start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
                setSpan(RelativeSizeSpan(.86f), start, length, Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
            }
        }
    }
    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) { super.onLayout(changed, left, top, right, bottom); position() }
    private fun position() {
        val rect = bounds
        if (rect.width() <= 0 || rect.height() <= 0) return
        val max = (rect.width() - size - margin * 2).coerceAtLeast(1)
        if (status.maxWidth != max) status.maxWidth = max
        val placement = OverlayPlacement.inside(ImageArea(rect.left, rect.top, rect.right, rect.bottom), toolbar.width.coerceAtLeast(size), size,
            margin, preferences.getInt("corner", 0).coerceIn(0, 3))
        val old = toolbar.layoutParams as LayoutParams
        if (old.gravity != (Gravity.TOP or Gravity.LEFT) || old.leftMargin != placement.left || old.topMargin != placement.top)
            toolbar.layoutParams = LayoutParams(-2, size, Gravity.TOP or Gravity.LEFT).apply { leftMargin = placement.left; topMargin = placement.top }
    }
    private fun openMenu() {
        close()
        val content = ui.column().apply { setPadding(ui.dp(6), ui.dp(6), ui.dp(6), ui.dp(6)) }
        fun item(title: String, icon: Int, action: () -> Unit) {
            content.addView(ui.row().apply {
                minimumHeight = size; setPadding(ui.dp(10), 0, ui.dp(10), 0)
                background = ui.touch(Color.TRANSPARENT, Color.TRANSPARENT)
                addView(ui.iconView(icon), LinearLayout.LayoutParams(ui.dp(22), ui.dp(22)).apply { marginEnd = ui.dp(12) })
                addView(ui.text(title), LinearLayout.LayoutParams(0, -2, 1f))
                if (title != "Отключить") addView(ui.iconView(R.drawable.ic_chevron_right, ui.muted), LinearLayout.LayoutParams(ui.dp(16), ui.dp(16)))
                isClickable = true; isFocusable = true; setOnClickListener { action() }
            })
        }
        item("Отправить команды", R.drawable.ic_keyboard) { commands() }
        item("Настройки подключения", R.drawable.ic_settings) { connection() }
        item("Настройка плашки", R.drawable.ic_devices) { overlaySettings() }
        content.addView(ui.divider())
        item("Отключить", R.drawable.ic_player_stop) { close(); client.disconnect() }
        val rect = bounds
        val popupWidth = min(ui.dp(288), rect.width()-margin*2).coerceAtLeast(size)
        val next = PopupWindow(content, popupWidth, -2, true).apply {
            setBackgroundDrawable(ui.shape(radius = 8)); elevation = ui.dp(4).toFloat(); isOutsideTouchable = true
            inputMethodMode = PopupWindow.INPUT_METHOD_NOT_NEEDED
        }
        popup = next; next.setOnDismissListener { if (popup === next) popup = null }
        val popupHeight = size*4 + ui.dp(13)
        val x = toolbar.left.coerceIn(margin, (rect.right-popupWidth-margin).coerceAtLeast(margin))
        val preferred = if (toolbar.top > height/2) toolbar.top-popupHeight-ui.dp(6) else toolbar.bottom+ui.dp(6)
        val y = preferred.coerceIn(margin, (rect.bottom-popupHeight-margin).coerceAtLeast(margin))
        val location = IntArray(2); getLocationOnScreen(location)
        next.showAtLocation(this, Gravity.TOP or Gravity.LEFT, location[0]+x, location[1]+y)
    }
    private fun modal(title: String, width: Int = 440, build: (LinearLayout) -> Unit) {
        close()
        val next = ui.modal(title, width, height.takeIf { it > 0 } ?: resources.displayMetrics.heightPixels) { body, _ -> build(body) }
        dialog = next; next.setOnDismissListener { if (dialog === next) dialog = null }
        @Suppress("DEPRECATION")
        next.window?.decorView?.systemUiVisibility = rootView.systemUiVisibility
    }
    private fun commands(): Unit = modal("Отправить команды", 360) { body ->
        body.addView(ui.button("Правая кнопка", R.drawable.ic_mouse) { client.rightClick(); close() }, LinearLayout.LayoutParams(-2, -2))
        body.addView(ui.row().apply {
            setPadding(0, ui.dp(8), 0, 0)
            addView(ui.button("Esc", R.drawable.ic_keyboard) { client.tapKey(0x1b); close() }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) })
            addView(ui.button("Win", R.drawable.ic_keyboard) { client.tapKey(0x5b); close() })
        })
        body.addView(ui.text("Команда отправляется на подключённый ПК.", 12f, true), LinearLayout.LayoutParams(-1, -2).apply { topMargin = ui.dp(16) })
    }
    private fun connection(): Unit = modal("Настройки подключения") { body ->
        body.addView(ui.setting("Разрешение экрана", "${state.width}×${state.height}", R.drawable.ic_devices) { resolution() }); body.addView(ui.divider())
        body.addView(ui.setting("Поворот экрана", if (state.width < state.height) "Портретная" else "Альбомная", R.drawable.ic_rotate) { orientation() }); body.addView(ui.divider())
        body.addView(ui.setting("Качество", qualityLabel(), R.drawable.ic_network) { quality() }); body.addView(ui.divider())
        body.addView(ui.setting("Управление", if (trackpad) "Трекпад" else "Касание", R.drawable.ic_hand_move) { input() }); body.addView(ui.divider())
        body.addView(ui.check("Диагностические журналы", DiagnosticLog.isEnabled(context)) { checked ->
            try { DiagnosticLog.setEnabled(context, checked) }
            catch (error: java.io.IOException) { Toast.makeText(context, error.message, Toast.LENGTH_LONG).show(); connection() }
        })
    }
    private fun resolution(): Unit = modal("Разрешение экрана") { body ->
        val group = RadioGroup(context)
        for (mode in VideoMode.choices) group.addView(ui.radio(mode.label,
            state.width == mode.width && state.height == mode.height || state.height == mode.width && state.width == mode.height,
            !state.changingMode && !state.mirrored) { selected(mode); client.resolution(mode.oriented(state.width < state.height)); close() }.apply { id = View.generateViewId() })
        body.addView(group)
        if (state.mirrored) body.addView(ui.text("При дублировании разрешение задаётся в Windows.", 12f, true))
    }
    private fun orientation(): Unit = modal("Поворот экрана", 360) { body ->
        val group = RadioGroup(context)
        for ((portrait, title) in listOf(false to "Альбомная", true to "Портретная")) group.addView(ui.radio(title, (state.width < state.height) == portrait, !state.changingMode && !state.mirrored) {
            preferences.edit().putBoolean("portrait", portrait).apply()
            val base = VideoMode.saved(maxOf(state.width, state.height), minOf(state.width, state.height))
            client.resolution(base.oriented(portrait)); close()
        }.apply { id = View.generateViewId() })
        body.addView(group)
    }
    private fun qualityLabel() = when (preferences.getString("quality", "auto")) { "low" -> "Экономичное"; "high" -> "Высокое"; else -> "Автоматически" }
    private fun quality(): Unit = modal("Качество") { body ->
        val group = RadioGroup(context)
        for ((mode, title) in listOf("auto" to "Автоматически · по состоянию соединения", "low" to "Экономичное · 4 Мбит/с, 20 fps", "high" to "Высокое · 12 Мбит/с, 30 fps")) group.addView(ui.radio(title, preferences.getString("quality", "auto") == mode, !state.changingMode) {
            preferences.edit().putString("quality", mode).apply(); client.setQuality(mode); close()
        }.apply { id = View.generateViewId() })
        body.addView(group)
    }
    private fun input(): Unit = modal("Управление", 360) { body ->
        val group = RadioGroup(context)
        for ((enabled, title) in listOf(false to "Касание", true to "Трекпад")) group.addView(ui.radio(title, trackpad == enabled) {
            trackpad = enabled; video.trackpad = enabled; preferences.edit().putBoolean("trackpad", enabled).apply(); close()
        }.apply { id = View.generateViewId() })
        body.addView(group)
    }
    private fun overlaySettings(): Unit = modal("Настройка плашки") { body ->
        body.addView(ui.text("Положение на экране", 12f, true)); body.addView(ui.space(8))
        val radios = mutableListOf<Pair<Int, RadioButton>>()
        for (row in listOf(listOf(2 to "Слева вверху", 3 to "Справа вверху"), listOf(0 to "Слева внизу", 1 to "Справа внизу"))) {
            body.addView(ui.row().apply {
                for ((index, title) in row) {
                    val radio = ui.radio(title, preferences.getInt("corner", 0) == index) {
                        preferences.edit().putInt("corner", index).apply()
                        for ((value, button) in radios) button.isChecked = value == index
                        position()
                    }.apply { textSize = 13f }
                    radios += index to radio
                    addView(radio, LinearLayout.LayoutParams(0, -2, 1f))
                }
            })
        }
        body.addView(ui.space(8))
        body.addView(ui.check("Показать детали подключения", preferences.getBoolean("details", true)) { checked ->
            preferences.edit().putBoolean("details", checked).apply(); updateDetails(); post { position() }
        })
        body.addView(ui.text("Меню и имя ПК остаются видимыми.", 12f, true))
    }
}
