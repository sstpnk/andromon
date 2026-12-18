package dev.andromon.core

import java.nio.file.Files
import org.junit.Assert.*
import org.junit.Test

class DiagnosticWriterTest {
    @Test fun disabledLoggingDoesNotAccessStorageLogcatOrReports() {
        var touched = false
        val writer = DiagnosticWriter(Any(), { false }, { touched = true; error("disabled writer accessed storage") },
            { touched = true }, { touched = true }, { touched = true })
        for (event in listOf("APP_START", "SESSION_CLOSED", "VIDEO_RENDERED count=1 size=1280x800", "FATAL failure")) writer.record(event)
        assertFalse(touched)
    }
    @Test fun allInstancesRespectDisableAndCanResumeWithoutRemovingOldReports() {
        val root = Files.createTempDirectory("andromon-diagnostics").toFile()
        val lock = Any()
        var enabled = true
        val output = mutableListOf<String>()
        val scans = mutableListOf<String>()
        fun writer() = DiagnosticWriter(lock, { enabled }, { root }, { output.add(it) }, { scans.add(it.name) }, { throw it })
        try {
            val first = writer(); val crashHandler = writer()
            first.record("VIDEO_RENDERED count=1 size=1280x800")
            assertTrue(root.listFiles()!!.any { it.name.startsWith("report-") })
            val before = root.listFiles()!!.associate { it.name to it.readText() }
            val outputs = output.size; val scanned = scans.size
            synchronized(lock) { enabled = false }
            first.record("SESSION_CLOSED"); crashHandler.record("FATAL failure")
            assertEquals(before, root.listFiles()!!.associate { it.name to it.readText() })
            assertEquals(outputs, output.size); assertEquals(scanned, scans.size)
            synchronized(lock) { enabled = true }
            crashHandler.record("LOGGING_ENABLED")
            assertTrue(root.resolve("diagnostics.log").readText().contains("LOGGING_ENABLED"))
        } finally { root.deleteRecursively() }
    }
}
