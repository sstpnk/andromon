package dev.andromon.core

import org.junit.Assert.*
import org.junit.Test

class VideoModeTest {
    @Test fun oldPreferencesUseTabletDefault() {
        assertEquals(VideoMode(1280, 800), VideoMode.saved(0, 0))
        assertEquals(VideoMode(1920, 1080), VideoMode.saved(1920, 1080))
    }
    @Test fun portraitPreservesPixelCount() {
        for (mode in VideoMode.choices) {
            val portrait = mode.oriented(true)
            assertEquals(mode.width * mode.height, portrait.width * portrait.height)
            assertTrue(portrait.height > portrait.width)
            assertEquals(mode, mode.oriented(false))
        }
    }
}
