package dev.andromon.client

import android.app.AlertDialog
import android.content.Context
import android.graphics.*
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.os.SystemClock
import android.text.TextUtils
import android.view.*
import android.widget.*
import dev.andromon.core.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.collect
import org.json.JSONObject
import kotlin.math.min

/** Video and local controls are siblings, including on Android 6. */
class StreamPane(context: Context, private val client: SessionClient, private val selected: (VideoMode) -> Unit) : FrameLayout(context) {
    private val video = VideoPane(context, client)
    private val toolbar = LinearLayout(context)
    private val menu = TextView(context)
    private val status = TextView(context)
    private val preferences = context.getSharedPreferences("stream_overlay", Context.MODE_PRIVATE)
    private val size = dp(48)
    private val margin = dp(12)
    private var state = ClientState()
    private var popup: PopupWindow? = null
    private var dialog: AlertDialog? = null
    private var scroll: ScrollView? = null
    private var pointerJob: Job? = null
    private var touchTarget: View? = null
    private var downTime = 0L
    private var cursorRoot: View? = null
    private val cursor = RemoteCursor()
    private var trackpad = preferences.getBoolean("trackpad", false)
    private val image: Rect get() = video.imageBounds

    init {
        addView(video, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        toolbar.gravity = Gravity.CENTER_VERTICAL
        toolbar.isClickable = true
        toolbar.background = GradientDrawable().apply { setColor(0xdd18303b.toInt()); cornerRadius = dp(12).toFloat() }
        toolbar.elevation = dp(4).toFloat()
        menu.text = "☰"; menu.textSize = 25f; menu.setTextColor(Color.WHITE)
        menu.gravity = Gravity.CENTER; menu.includeFontPadding = false
        menu.contentDescription = "Меню компьютера"; menu.setOnClickListener { openMenu() }
        toolbar.addView(menu, LinearLayout.LayoutParams(size, size))
        status.textSize = 14f; status.setTextColor(Color.WHITE)
        status.isSingleLine = true; status.ellipsize = TextUtils.TruncateAt.END
        status.gravity = Gravity.CENTER_VERTICAL; status.includeFontPadding = false
        status.setPadding(0, 0, margin, 0)
        toolbar.addView(status, LinearLayout.LayoutParams(LayoutParams.WRAP_CONTENT, size))
        addView(toolbar, LayoutParams(LayoutParams.WRAP_CONTENT, size))
        applyDetails()
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        pointerJob = CoroutineScope(Dispatchers.Main.immediate).launch { client.remotePointer.collect { pointer(it) } }
    }

    override fun onDetachedFromWindow() {
        pointerJob?.cancel(); pointerJob = null
        closeMenus(); clearCursor()
        super.onDetachedFromWindow()
    }

    fun update(value: ClientState) {
        if (value.notice.isNotEmpty() && value.notice != state.notice) Toast.makeText(context, value.notice, Toast.LENGTH_LONG).show()
        state = value
        video.trackpad = trackpad
        video.videoSize(value.width, value.height)
        status.text = "${value.host} · ${value.width}×${value.height} · ${value.fps} fps · ${value.bitrateKbps / 1000.0} Мбит/с · ${value.mediaTransport}"
        post { position(); publish() }
    }

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) {
        super.onLayout(changed, left, top, right, bottom)
        position(); publish()
    }

    private fun position() {
        val rect = image
        if (rect.width() <= 0 || rect.height() <= 0) return
        val maxDetailsWidth = (rect.width() - size - margin * 2).coerceAtLeast(1)
        if (status.maxWidth != maxDetailsWidth) status.maxWidth = maxDetailsWidth
        val corner = preferences.getInt("corner", 0).coerceIn(0, 3)
        val placement = OverlayPlacement.inside(ImageArea(rect.left, rect.top, rect.right, rect.bottom),
            toolbar.width.coerceAtLeast(size), size, margin, corner)
        val next = LayoutParams(LayoutParams.WRAP_CONTENT, size, Gravity.TOP or Gravity.LEFT).apply {
            leftMargin = placement.left
            topMargin = placement.top
        }
        val old = toolbar.layoutParams as LayoutParams
        if (old.gravity != next.gravity || old.leftMargin != next.leftMargin || old.topMargin != next.topMargin ||
            old.rightMargin != next.rightMargin || old.bottomMargin != next.bottomMargin) toolbar.layoutParams = next
    }

    private fun applyDetails() { status.visibility = if (preferences.getBoolean("details", true)) VISIBLE else GONE }

    private fun publish() {
        val rect = image
        if (!isAttachedToWindow || rect.width() <= 0 || rect.height() <= 0 || menu.width <= 0) return
        val root = IntArray(2); val button = IntArray(2)
        getLocationOnScreen(root); menu.getLocationOnScreen(button)
        val x = (button[0] - root[0] - rect.left).toDouble() / rect.width()
        val y = (button[1] - root[1] - rect.top).toDouble() / rect.height()
        if (x < 0 || y < 0 || x + menu.width.toDouble() / rect.width() > 1.001 || y + menu.height.toDouble() / rect.height() > 1.001) return
        client.overlay(x.coerceIn(0.0, 1.0), y.coerceIn(0.0, 1.0),
            (x + menu.width.toDouble() / rect.width()).coerceIn(0.0, 1.0),
            (y + menu.height.toDouble() / rect.height()).coerceIn(0.0, 1.0), popup != null || dialog != null)
    }

    private fun closeMenus() {
        popup?.dismiss(); popup = null
        dialog?.dismiss(); dialog = null
        scroll = null; clearCursor()
    }

    private fun row(title: String, action: () -> Unit): TextView = TextView(context).apply {
        text = title; textSize = 16f; setTextColor(Color.WHITE); gravity = Gravity.CENTER_VERTICAL
        setPadding(dp(20), 0, dp(20), 0); minHeight = size; isClickable = true
        setOnClickListener { action() }
    }

    private fun openMenu() {
        closeMenus()
        val content = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
        content.addView(row("Отправить команды") { commands() })
        content.addView(row("Настройки подключения") { connection() })
        content.addView(row("Настройка плашки") { overlaySettings() })
        content.addView(row("Отключить") { closeMenus(); client.disconnect() })
        val popupWidth = min(dp(280), image.width() - margin * 2).coerceAtLeast(size)
        val next = PopupWindow(content, popupWidth, LayoutParams.WRAP_CONTENT, true).apply {
            setBackgroundDrawable(GradientDrawable().apply { setColor(0xff18303b.toInt()); cornerRadius = dp(10).toFloat() })
            elevation = dp(8).toFloat(); isOutsideTouchable = true
            inputMethodMode = PopupWindow.INPUT_METHOD_NOT_NEEDED
        }
        popup = next
        next.setOnDismissListener { if (popup === next) { popup = null; clearCursor(); publish() } }
        val location = IntArray(2); getLocationOnScreen(location)
        val rect = image; val popupHeight = size * 4
        val x = toolbar.left.coerceIn(rect.left + margin, (rect.right - popupWidth - margin).coerceAtLeast(rect.left + margin))
        val preferred = if (toolbar.top > height / 2) toolbar.top - popupHeight else toolbar.bottom
        val y = preferred.coerceIn(rect.top + margin, (rect.bottom - popupHeight - margin).coerceAtLeast(rect.top + margin))
        next.showAtLocation(this, Gravity.TOP or Gravity.LEFT, location[0] + x, location[1] + y)
        publish()
    }

    private fun modal(title: String, build: (LinearLayout) -> Unit) {
        closeMenus()
        val body = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL; setPadding(dp(12), 0, dp(12), 0) }
        val bounded = object : ScrollView(context) {
            override fun onMeasure(w: Int, h: Int) {
                val limit = (image.height() - dp(180)).coerceAtLeast(dp(96))
                super.onMeasure(w, MeasureSpec.makeMeasureSpec(min(MeasureSpec.getSize(h).takeIf { it > 0 } ?: limit, limit), MeasureSpec.AT_MOST))
            }
        }
        bounded.addView(body); build(body)
        scroll = bounded
        val next = AlertDialog.Builder(context, android.R.style.Theme_Material_Dialog_Alert)
            .setTitle(title).setView(bounded).setPositiveButton("Готово", null).create()
        dialog = next
        next.setOnDismissListener { if (dialog === next) { dialog = null; scroll = null; clearCursor(); publish() } }
        next.show()
        next.window?.decorView?.systemUiVisibility = rootView.systemUiVisibility
        next.window?.setLayout(min(dp(480), image.width() - margin * 2).coerceAtLeast(dp(180)), LayoutParams.WRAP_CONTENT)
        next.window?.decorView?.post { publish() }
    }

    private fun radio(body: LinearLayout, title: String, checked: Boolean, enabled: Boolean = true, action: () -> Unit) {
        body.addView(RadioButton(context).apply {
            text = title; isChecked = checked; isEnabled = enabled; minHeight = size
            setTextColor(Color.WHITE); setOnClickListener { if (!checked) action() }
        })
    }

    private fun commands(): Unit = modal("Отправить команды") { body ->
        body.addView(row("Правая кнопка мыши") { client.rightClick(); closeMenus() })
        body.addView(row("Esc") { client.tapKey(0x1b); closeMenus() })
        body.addView(row("Win") { client.tapKey(0x5b); closeMenus() })
    }

    private fun connection(): Unit = modal("Настройки подключения") { body ->
        body.addView(CheckBox(context).apply {
            text = "Диагностические журналы"; setTextColor(Color.WHITE); minHeight = size
            isChecked = DiagnosticLog.isEnabled(context)
            var restoring = false
            setOnCheckedChangeListener { button, checked ->
                if (restoring) return@setOnCheckedChangeListener
                try { DiagnosticLog.setEnabled(context, checked) }
                catch (error: java.io.IOException) {
                    restoring = true; button.isChecked = !checked; restoring = false
                    Toast.makeText(context, error.message, Toast.LENGTH_LONG).show()
                }
            }
        })
        body.addView(row("Разрешение экрана · ${state.width}×${state.height}") { resolution() })
        body.addView(row("Поворот экрана") { orientation() })
        body.addView(row("Качество · ${qualityLabel()}") { quality() })
        body.addView(row(if (trackpad) "Ввод · трекпад" else "Ввод · тач") {
            trackpad = !trackpad; video.trackpad = trackpad
            preferences.edit().putBoolean("trackpad", trackpad).apply(); connection()
        })
    }

    private fun resolution(): Unit = modal("Разрешение экрана") { body ->
        for (mode in VideoMode.choices) radio(body, mode.label, state.width == mode.width && state.height == mode.height || state.height == mode.width && state.width == mode.height,
            !state.changingMode && !state.mirrored) {
            selected(mode); client.resolution(mode.oriented(state.width < state.height)); closeMenus()
        }
        if (state.mirrored) body.addView(row("При дублировании разрешение задаётся в Windows") {})
    }

    private fun orientation(): Unit = modal("Поворот экрана") { body ->
        for ((portrait, title) in listOf(false to "Альбомная", true to "Портретная")) {
            radio(body, title, (state.width < state.height) == portrait, !state.changingMode && !state.mirrored) {
                preferences.edit().putBoolean("portrait", portrait).apply()
                val base = VideoMode.saved(maxOf(state.width, state.height), minOf(state.width, state.height))
                client.resolution(base.oriented(portrait)); closeMenus()
            }
        }
    }

    private fun qualityLabel() = when (preferences.getString("quality", "auto")) { "low" -> "Экономичное"; "high" -> "Высокое"; else -> "Автоматически" }
    private fun quality(): Unit = modal("Качество") { body ->
        for ((mode, title) in listOf("auto" to "Автоматически · по состоянию Wi-Fi", "low" to "Экономичное · 4 Мбит/с, 20 fps", "high" to "Высокое · 12 Мбит/с, 30 fps")) {
            radio(body, title, preferences.getString("quality", "auto") == mode, !state.changingMode) {
                preferences.edit().putString("quality", mode).apply(); client.setQuality(mode); closeMenus()
            }
        }
    }

    private fun overlaySettings(): Unit = modal("Настройка плашки") { body ->
        listOf("Левый нижний", "Правый нижний", "Левый верхний", "Правый верхний").forEachIndexed { index, title ->
            radio(body, title, preferences.getInt("corner", 0) == index) {
                preferences.edit().putInt("corner", index).apply(); position(); overlaySettings()
            }
        }
        body.addView(CheckBox(context).apply {
            text = "Показать детали подключения"; setTextColor(Color.WHITE); minHeight = size
            isChecked = preferences.getBoolean("details", true)
            setOnCheckedChangeListener { _, checked -> preferences.edit().putBoolean("details", checked).apply(); applyDetails(); post { publish() } }
        })
    }

    private fun clearCursor() { cursorRoot?.overlay?.remove(cursor); cursorRoot = null }
    private fun pointer(event: JSONObject) {
        val action = event.optString("action")
        val rect = image
        val location = IntArray(2); getLocationOnScreen(location)
        val x = location[0] + rect.left + event.optDouble("x").toFloat() * (rect.width() - 1)
        val y = location[1] + rect.top + event.optDouble("y").toFloat() * (rect.height() - 1)
        val active = dialog?.window?.decorView ?: popup?.contentView
        if (active != null) {
            if (cursorRoot !== active) { clearCursor(); cursorRoot = active; active.overlay.add(cursor) }
            val origin = IntArray(2); active.getLocationOnScreen(origin)
            cursor.x = x - origin[0]; cursor.y = y - origin[1]
            cursor.setBounds(0, 0, active.width, active.height); cursor.invalidateSelf()
        } else clearCursor()
        if (action == "wheel") { scroll?.smoothScrollBy(0, (-event.optDouble("wheel") * dp(48)).toInt()); return }
        if (action == "move" && touchTarget == null) return
        if (action == "down" && active != null) {
            val origin = IntArray(2); active.getLocationOnScreen(origin)
            if (x < origin[0] || x >= origin[0] + active.width || y < origin[1] || y >= origin[1] + active.height) {
                closeMenus(); touchTarget = null; return
            }
        }
        if (action == "down") { touchTarget = active ?: menu; downTime = SystemClock.uptimeMillis() }
        val target = touchTarget ?: return
        val origin = IntArray(2); target.getLocationOnScreen(origin)
        val code = when (action) { "down" -> MotionEvent.ACTION_DOWN; "up" -> MotionEvent.ACTION_UP; "cancel" -> MotionEvent.ACTION_CANCEL; else -> MotionEvent.ACTION_MOVE }
        val touch = MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), code, x - origin[0], y - origin[1], 0)
        try { if (target.isAttachedToWindow) target.dispatchTouchEvent(touch) } finally { touch.recycle() }
        if (action == "up" || action == "cancel") touchTarget = null
    }

    private class RemoteCursor : Drawable() {
        var x = 0f; var y = 0f
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        override fun draw(canvas: Canvas) {
            val path = Path().apply { moveTo(x, y); lineTo(x + 2, y + 21); lineTo(x + 8, y + 15); lineTo(x + 17, y + 14); close() }
            paint.style = Paint.Style.FILL; paint.color = Color.WHITE; canvas.drawPath(path, paint)
            paint.style = Paint.Style.STROKE; paint.strokeWidth = 2f; paint.color = Color.BLACK; canvas.drawPath(path, paint)
        }
        override fun setAlpha(alpha: Int) { paint.alpha = alpha }
        override fun setColorFilter(filter: ColorFilter?) { paint.colorFilter = filter }
        @Deprecated("Drawable opacity") override fun getOpacity() = PixelFormat.TRANSLUCENT
    }
}
