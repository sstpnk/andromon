package dev.andromon.core

import org.junit.Assert.*
import org.junit.Test

class RenderTimingTest {
    @Test fun delayedCallbackUsesTheActualRenderTime() {
        // The listener can deliver this event several seconds after the frame was rendered.
        assertEquals(20L, RenderTiming.latencyMs(1_000_000_000, 1_020_000_000))
        assertEquals(10000L, RenderTiming.latencyMs(1_000_000_000, 20_000_000_000))
    }
    @Test fun invalidCodecTimestampCannotCreateFalseCongestion() {
        assertNull(RenderTiming.latencyMs(1_000_000_000, 0))
        assertNull(RenderTiming.latencyMs(1_000_000_000, 999_000_000))
    }
}
