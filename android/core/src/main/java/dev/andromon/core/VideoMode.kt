package dev.andromon.core

data class VideoMode(val width: Int, val height: Int) {
    val label: String get() = "$width × $height"
    fun oriented(portrait: Boolean) = if (portrait) VideoMode(height, width) else this
    companion object {
        val choices = listOf(VideoMode(800, 600), VideoMode(1024, 600), VideoMode(1024, 768),
            VideoMode(1280, 720), VideoMode(1280, 800), VideoMode(1366, 768), VideoMode(1440, 900),
            VideoMode(1600, 900), VideoMode(1920, 1080), VideoMode(1920, 1200))
        val default = VideoMode(1280, 800)
        fun saved(width: Int, height: Int): VideoMode = choices.firstOrNull { it.width == width && it.height == height } ?: default
    }
}
