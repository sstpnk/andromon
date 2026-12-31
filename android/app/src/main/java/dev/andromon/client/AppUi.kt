package dev.andromon.client

import android.app.AlertDialog
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.*
import kotlin.math.min

/** Small platform-only UI kit shared by the connection screen and video controls. */
class AppUi(val context: Context) {
    private val preferences = context.getSharedPreferences("ui", Context.MODE_PRIVATE)
    val dark get() = preferences.getString("theme", "dark") != "light"
    val bg get() = color(if (dark) "#181b1f" else "#f7f8fa")
    val surface get() = color(if (dark) "#262a30" else "#ffffff")
    val fg get() = color(if (dark) "#e8ebef" else "#1c2128")
    val muted get() = color(if (dark) "#99a2af" else "#646e7d")
    val border get() = color(if (dark) "#464e59" else "#c6cdd7")
    val problem get() = color(if (dark) "#ffb4ab" else "#a12424")
    fun theme(dark: Boolean) { preferences.edit().putString("theme", if (dark) "dark" else "light").apply() }
    fun dp(value: Int) = (value * context.resources.displayMetrics.density + .5f).toInt()
    fun text(value: String, size: Float = 14f, secondary: Boolean = false, bold: Boolean = false) = TextView(context).apply {
        text = value; textSize = size; setTextColor(if (secondary) muted else fg)
        includeFontPadding = false
        if (bold) setTypeface(typeface, Typeface.BOLD)
    }
    fun column() = LinearLayout(context).apply { orientation = LinearLayout.VERTICAL }
    fun row() = LinearLayout(context).apply { gravity = Gravity.CENTER_VERTICAL }
    fun shape(fill: Int = surface, line: Int = border, radius: Int = 6) = GradientDrawable().apply {
        setColor(fill); cornerRadius = dp(radius).toFloat(); if (line != Color.TRANSPARENT) setStroke(dp(1), line)
    }
    fun touch(fill: Int = surface, line: Int = border) = RippleDrawable(
        ColorStateList.valueOf(if (dark) 0x22ffffff else 0x18000000), shape(fill, line), shape(Color.WHITE, Color.TRANSPARENT))
    fun icon(resource: Int, tint: Int = fg, size: Int = 22) = context.getDrawable(resource)!!.mutate().apply {
        setTint(tint); setBounds(0, 0, dp(size), dp(size))
    }
    fun iconView(resource: Int, tint: Int = fg) = ImageView(context).apply {
        setImageDrawable(icon(resource, tint)); importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }
    fun button(value: String, resource: Int = 0, primary: Boolean = false, plain: Boolean = false, action: () -> Unit) = Button(context).apply {
        text = value; textSize = 14f; isAllCaps = false; gravity = Gravity.CENTER
        minHeight = dp(48); minimumHeight = dp(48); minWidth = 0; minimumWidth = 0
        setPadding(dp(14), dp(8), dp(14), dp(8)); includeFontPadding = false
        val tint = if (primary) bg else fg
        setTextColor(ColorStateList(arrayOf(intArrayOf(-android.R.attr.state_enabled), intArrayOf()), intArrayOf(muted, tint)))
        background = touch(if (primary) fg else if (plain) Color.TRANSPARENT else surface,
            if (plain) Color.TRANSPARENT else if (primary) fg else border)
        if (resource != 0) {
            val trailing = resource == R.drawable.ic_arrow_right || resource == R.drawable.ic_chevron_down
            setCompoundDrawablesRelative(if (trailing) null else icon(resource, tint), null, if (trailing) icon(resource, tint, if (resource == R.drawable.ic_chevron_down) 16 else 22) else null, null)
            compoundDrawablePadding = dp(8)
            if (resource == R.drawable.ic_chevron_down) {
                gravity = Gravity.START or Gravity.CENTER_VERTICAL; textSize = 13f
                setPadding(dp(10), dp(8), dp(10), dp(8))
            }
        }
        setOnClickListener { action() }
    }
    fun iconButton(description: String, resource: Int, action: () -> Unit) = ImageButton(context).apply {
        contentDescription = description; setImageDrawable(icon(resource)); setPadding(dp(12), dp(12), dp(12), dp(12))
        background = touch(Color.TRANSPARENT, Color.TRANSPARENT); minimumWidth = dp(48); minimumHeight = dp(48)
        setOnClickListener { action() }
    }
    fun check(title: String, checked: Boolean, action: (Boolean) -> Unit) = CheckBox(context).apply {
        text = title; textSize = 14f; minHeight = dp(48); setTextColor(fg)
        buttonTintList = ColorStateList.valueOf(fg); isChecked = checked
        setOnCheckedChangeListener { _, value -> action(value) }
    }
    fun radio(title: String, checked: Boolean, enabled: Boolean = true, action: () -> Unit) = RadioButton(context).apply {
        text = title; textSize = 14f; minHeight = dp(48); setTextColor(if (enabled) fg else muted)
        buttonTintList = ColorStateList.valueOf(if (enabled) fg else muted)
        isChecked = checked; isEnabled = enabled; setOnClickListener { action() }
    }
    fun setting(title: String, value: String, resource: Int, action: () -> Unit): LinearLayout = row().apply {
        minimumHeight = dp(64); background = touch(Color.TRANSPARENT, Color.TRANSPARENT)
        addView(iconView(resource), LinearLayout.LayoutParams(dp(24), dp(24)).apply { marginEnd = dp(12) })
        addView(column().apply {
            addView(text(title)); if (value.isNotEmpty()) addView(text(value, 12f, true), LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4) })
        }, LinearLayout.LayoutParams(0, -2, 1f))
        addView(iconView(R.drawable.ic_chevron_right, muted), LinearLayout.LayoutParams(dp(18), dp(18)))
        isFocusable = true; isClickable = true; setOnClickListener { action() }
    }
    fun divider() = View(context).apply { setBackgroundColor(border); layoutParams = LinearLayout.LayoutParams(-1, dp(1)) }
    fun space(height: Int) = View(context).apply { layoutParams = LinearLayout.LayoutParams(1, dp(height)) }

    fun actions(left: View, right: View) = object : ViewGroup(context) {
        private var wrapped = false
        init { addView(left, LayoutParams(-2, -2)); addView(right, LayoutParams(-2, -2)) }
        override fun onMeasure(w: Int, h: Int) {
            val width = MeasureSpec.getSize(w)
            val available = MeasureSpec.makeMeasureSpec(width, MeasureSpec.AT_MOST)
            val natural = MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED)
            left.measure(available, natural); right.measure(available, natural)
            wrapped = left.measuredWidth + right.measuredWidth + dp(12) > width
            setMeasuredDimension(width, if (wrapped) left.measuredHeight + dp(8) + right.measuredHeight else maxOf(left.measuredHeight, right.measuredHeight))
        }
        override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
            left.layout(0, 0, left.measuredWidth, left.measuredHeight)
            val y = if (wrapped) left.measuredHeight+dp(8) else (height-right.measuredHeight)/2
            right.layout(width-right.measuredWidth, y, width, y+right.measuredHeight)
        }
    }

    fun modal(title: String, width: Int = 440, maxHeight: Int = context.resources.displayMetrics.heightPixels,
              done: Boolean = true, cancel: (() -> Unit)? = null, build: (LinearLayout, AlertDialog) -> Unit): AlertDialog {
        val dialog = AlertDialog.Builder(context).create()
        val body = column().apply { setPadding(dp(20), dp(12), dp(20), dp(20)); background = shape(surface, border, 10) }
        val heading = row()
        heading.addView(text(title, 18f, bold = true), LinearLayout.LayoutParams(0, -2, 1f))
        heading.addView(iconButton("Закрыть окно", R.drawable.ic_x) { dialog.dismiss(); cancel?.invoke() }, LinearLayout.LayoutParams(dp(48), dp(48)))
        body.addView(heading)
        val contents = column()
        val bounded = object : ScrollView(context) {
            override fun onMeasure(w: Int, h: Int) {
                val limit = (maxHeight - dp(if (done) 180 else 132)).coerceAtLeast(dp(96))
                super.onMeasure(w, MeasureSpec.makeMeasureSpec(min(MeasureSpec.getSize(h).takeIf { it > 0 } ?: limit, limit), MeasureSpec.AT_MOST))
            }
        }
        bounded.isFillViewport = false; bounded.addView(contents); body.addView(bounded)
        build(contents, dialog)
        if (done) body.addView(row().apply {
            gravity = Gravity.END; setPadding(0, dp(16), 0, 0)
            addView(button("Готово", primary = true) { dialog.dismiss() })
        })
        dialog.setView(body, 0, 0, 0, 0)
        dialog.setOnCancelListener { cancel?.invoke() }
        dialog.show()
        dialog.window?.apply {
            setBackgroundDrawableResource(android.R.color.transparent)
            setLayout(min(dp(width), context.resources.displayMetrics.widthPixels - dp(32)), ViewGroup.LayoutParams.WRAP_CONTENT)
        }
        return dialog
    }
    private fun color(value: String) = Color.parseColor(value)
}
