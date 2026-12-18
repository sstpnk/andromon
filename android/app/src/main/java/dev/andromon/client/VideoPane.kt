package dev.andromon.client

import android.content.Context
import android.view.Gravity
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import dev.andromon.core.SessionClient
import kotlin.math.abs
import kotlin.math.min

class VideoPane(context: Context, private val client: SessionClient) : FrameLayout(context) {
    private val video = SurfaceView(context)
    private var videoWidth = 1920
    private var videoHeight = 1080
    val imageBounds: android.graphics.Rect get() = android.graphics.Rect(video.left, video.top, video.right, video.bottom)
    var trackpad = false
    private var scrolling = false
    private var pointer = -1
    private var previousX = 0f
    private var previousY = 0f
    private var startX = 0f
    private var startY = 0f
    private var cursorX = .5f
    private var cursorY = .5f

    init {
        setBackgroundColor(android.graphics.Color.BLACK)
        addView(video, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT, Gravity.CENTER))
        video.holder.setFixedSize(videoWidth, videoHeight)
        video.holder.addCallback(object : SurfaceHolder.Callback {
            override fun surfaceCreated(holder: SurfaceHolder) { client.surfaceCreated(holder.surface) }
            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) { }
            override fun surfaceDestroyed(holder: SurfaceHolder) { client.surfaceDestroyed(holder.surface) }
        })
        isFocusableInTouchMode = true
    }
    fun videoSize(width: Int, height: Int) {
        if (width != videoWidth || height != videoHeight) {
            videoWidth = width; videoHeight = height
            video.holder.setFixedSize(width, height)
            fit()
        }
    }
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) { super.onSizeChanged(w, h, oldw, oldh); fit() }
    private fun fit() {
        if (width <= 0 || height <= 0) return
        val scale = min(width.toFloat() / videoWidth, height.toFloat() / videoHeight)
        video.layoutParams = LayoutParams((videoWidth * scale).toInt().coerceAtLeast(1), (videoHeight * scale).toInt().coerceAtLeast(1), Gravity.CENTER)
    }
    override fun onInterceptTouchEvent(event: MotionEvent) = true
    override fun onTouchEvent(event: MotionEvent): Boolean {
        val index = event.findPointerIndex(pointer).coerceAtLeast(0)
        val x = event.getX(index)
        val y = event.getY(index)
        fun direct(action: String) {
            cursorX = ((x - video.left) / video.width.coerceAtLeast(1)).coerceIn(0f, 1f)
            cursorY = ((y - video.top) / video.height.coerceAtLeast(1)).coerceIn(0f, 1f)
            client.touch(action, cursorX, cursorY)
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                pointer = event.getPointerId(0); scrolling = false
                startX = x; startY = y; previousX = x; previousY = y
                if (!trackpad) direct("down")
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                if (!scrolling && !trackpad) direct("cancel")
                scrolling = true; previousX = x; previousY = y
            }
            MotionEvent.ACTION_POINTER_UP -> {
                if (event.getPointerId(event.actionIndex) == pointer) {
                    val remaining = if (event.actionIndex == 0) 1 else 0
                    pointer = event.getPointerId(remaining)
                    previousX = event.getX(remaining); previousY = event.getY(remaining)
                }
            }
            MotionEvent.ACTION_MOVE -> {
                if (scrolling) client.scroll((previousX - x) / width.coerceAtLeast(1), (y - previousY) / height.coerceAtLeast(1))
                else if (trackpad) {
                    cursorX = (cursorX + (x - previousX) / video.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                    cursorY = (cursorY + (y - previousY) / video.height.coerceAtLeast(1)).coerceIn(0f, 1f)
                    client.touch("move", cursorX, cursorY)
                } else direct("move")
                previousX = x; previousY = y
            }
            MotionEvent.ACTION_UP -> {
                if (!scrolling) {
                    if (!trackpad) direct("up")
                    else if (abs(x - startX) + abs(y - startY) < 16 * resources.displayMetrics.density) {
                        client.touch("down", cursorX, cursorY); client.touch("up", cursorX, cursorY)
                    }
                }
                pointer = -1; scrolling = false; performClick()
            }
            MotionEvent.ACTION_CANCEL -> { client.touch("cancel", cursorX, cursorY); pointer = -1; scrolling = false }
        }
        return true
    }
    override fun performClick(): Boolean { super.performClick(); return true }
    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.action == MotionEvent.ACTION_SCROLL) {
            client.scroll(event.getAxisValue(MotionEvent.AXIS_HSCROLL) / 10f, event.getAxisValue(MotionEvent.AXIS_VSCROLL) / 10f)
            return true
        }
        return super.onGenericMotionEvent(event)
    }
}
