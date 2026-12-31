package dev.andromon.core

import org.junit.Assert.*
import org.junit.Test

class ReleaseVersionTest {
    @Test fun comparesNumericComponentsAndAcceptsVPrefix() {
        val current = ReleaseVersion.parse("0.1.9")!!
        assertTrue(ReleaseVersion.parse("v0.1.10")!! > current)
        assertTrue(ReleaseVersion.parse("1.0.0")!! > current)
        assertTrue(ReleaseVersion.parse("0.0.99")!! < current)
        assertEquals(current, ReleaseVersion.parse("v0.1.9"))
    }
    @Test fun rejectsMalformedAndPreReleaseTags() {
        for (tag in listOf("", "1.0", "1.0.0.1", "1.0.0-beta", "v1.0.0+build", "-1.0.0", "1.0.x", "9999999999.1.0")) assertNull(tag, ReleaseVersion.parse(tag))
    }
    @Test fun ignoresDraftAndPreviewReleases() {
        for ((draft, preview) in listOf(true to false, false to true)) {
            assertThrows(java.io.IOException::class.java) { ReleaseVersion.fromRelease("""{"tag_name":"v0.2.0","draft":$draft,"prerelease":$preview}""") }
        }
        assertEquals(ReleaseVersion(0, 2, 0), ReleaseVersion.fromRelease("""{"tag_name":"v0.2.0","draft":false,"prerelease":false}"""))
    }
}
