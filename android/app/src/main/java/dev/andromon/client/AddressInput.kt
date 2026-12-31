package dev.andromon.client

import android.content.Context
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.TextView

/** Native editor keeps Android 6 focus, selection, paste and IME handling in one view. */
class AddressInput(context: Context, onChange: (String) -> Unit, onSubmit: () -> Unit) : FrameLayout(context) {
    private val editor = EditText(context)
    private val border = GradientDrawable().apply { cornerRadius = dp(4).toFloat(); setColor(Color.TRANSPARENT) }
    private var updating = false
    private var error = false
    private var palette = AppUi(context)

    init {
        background = border
        editor.apply {
            setTextColor(Color.WHITE); setHintTextColor(0xff9aafb8.toInt()); textSize = 16f
            hint = "192.168.1.10"
            contentDescription = "IP-адрес компьютера"
            background = null
            setSingleLine(true)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
            imeOptions = EditorInfo.IME_ACTION_GO or EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN
            isFocusable = true; isFocusableInTouchMode = true; showSoftInputOnFocus = true
            setPadding(dp(12), dp(14), dp(12), 0)
            setOnFocusChangeListener { _, focused -> updateBorder(); if (focused) showKeyboard() }
            setOnClickListener { showKeyboard() }
            setOnEditorActionListener { _, action, _ ->
                if (action == EditorInfo.IME_ACTION_GO) { onSubmit(); true } else false
            }
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, start: Int, count: Int, after: Int) {}
                override fun onTextChanged(s: CharSequence?, start: Int, before: Int, count: Int) { if (!updating) onChange(s?.toString().orEmpty()) }
                override fun afterTextChanged(s: Editable?) {}
            })
        }
        addView(editor, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        addView(TextView(context).apply {
            text = "IP-адрес компьютера"; textSize = 11f; setTextColor(0xff9aafb8.toInt())
            isFocusable = false; isClickable = false
        }, LayoutParams(LayoutParams.WRAP_CONTENT, dp(18), Gravity.TOP or Gravity.START).apply { leftMargin = dp(12); topMargin = dp(2) })
        setOnClickListener { editor.requestFocus(); showKeyboard() }
        updateBorder()
        restyle(palette)
    }

    fun update(value: String, hasError: Boolean) {
        if (editor.text.toString() != value) {
            updating = true
            editor.setText(value); editor.setSelection(value.length)
            updating = false
        }
        error = hasError; updateBorder()
    }

    fun restyle(ui: AppUi) {
        palette = ui
        editor.setTextColor(ui.fg); editor.setHintTextColor(ui.muted)
        (getChildAt(1) as TextView).setTextColor(ui.muted)
        border.setColor(ui.surface); updateBorder()
    }

    private fun showKeyboard() {
        editor.post {
            if (editor.isAttachedToWindow && editor.hasFocus())
                (context.getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager).showSoftInput(editor, InputMethodManager.SHOW_IMPLICIT)
        }
    }
    private fun updateBorder() = border.setStroke(dp(if (editor.hasFocus()) 2 else 1),
        if (error) palette.problem else if (editor.hasFocus()) palette.fg else palette.border)
    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
}
