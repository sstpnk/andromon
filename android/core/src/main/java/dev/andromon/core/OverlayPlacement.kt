package dev.andromon.core

/** Image coordinates in the tablet viewport, independent of Android layout receivers. */
data class ImageArea(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val width get() = (right - left).coerceAtLeast(0)
    val height get() = (bottom - top).coerceAtLeast(0)
}

data class OverlayPlacement(val left: Int, val top: Int) {
    companion object {
        fun inside(image: ImageArea, width: Int, height: Int, margin: Int, corner: Int): OverlayPlacement {
            val left = image.left + margin.coerceAtMost((image.width - width).coerceAtLeast(0) / 2)
            val top = image.top + margin.coerceAtMost((image.height - height).coerceAtLeast(0) / 2)
            val right = (image.right - width - margin).coerceAtLeast(left)
            val bottom = (image.bottom - height - margin).coerceAtLeast(top)
            return OverlayPlacement(if (corner % 2 == 0) left else right, if (corner < 2) bottom else top)
        }
    }
}
