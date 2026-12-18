package dev.andromon.core

import org.junit.Assert.*
import org.junit.Test

class OverlayPlacementTest {
    @Test fun everyCornerRemainsInsideLetterboxedImage() {
        val image = ImageArea(0, 60, 1920, 1140)
        val expected = listOf(OverlayPlacement(12, 1080), OverlayPlacement(1428, 1080),
            OverlayPlacement(12, 72), OverlayPlacement(1428, 72))
        for (corner in 0..3) {
            val position = OverlayPlacement.inside(image, 480, 48, 12, corner)
            assertEquals(expected[corner], position)
            assertTrue(position.left >= image.left && position.left + 480 <= image.right)
            assertTrue(position.top >= image.top && position.top + 48 <= image.bottom)
        }
    }
    @Test fun portraitImageAndCollapsedBadgeUseTheImageOrigin() {
        val image = ImageArea(585, 0, 1335, 1200)
        assertEquals(OverlayPlacement(597, 1140), OverlayPlacement.inside(image, 48, 48, 12, 0))
        assertEquals(OverlayPlacement(1275, 12), OverlayPlacement.inside(image, 48, 48, 12, 3))
    }
}
