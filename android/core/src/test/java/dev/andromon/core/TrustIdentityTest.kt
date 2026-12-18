package dev.andromon.core

import org.junit.Assert.*
import org.junit.Test

class TrustIdentityTest {
    @Test fun changingTransportRequiresTheSamePinnedIdentity() {
        val known = TrustStore.Entry("12345678", byteArrayOf(1, 2, 3), "token")
        assertTrue(known.matches("12345678", byteArrayOf(1, 2, 3)))
        assertFalse(known.matches("12345678", byteArrayOf(1, 2, 4)))
        assertFalse(known.matches("87654321", byteArrayOf(1, 2, 3)))
    }
}
