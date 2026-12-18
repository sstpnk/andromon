package dev.andromon.core

import java.io.File
import java.io.IOException

/** All instances share the preference lock, including the crash handler. */
internal class DiagnosticWriter(
    private val lock: Any,
    private val enabled: () -> Boolean,
    private val directory: () -> File,
    private val output: (String) -> Unit,
    private val scan: (File) -> Unit,
    private val failure: (IOException) -> Unit,
) {
    fun record(message: String) = synchronized(lock) {
        if (!enabled()) return@synchronized
        output(message)
        try {
            val file = directory().resolve("diagnostics.log")
            file.parentFile?.mkdirs()
            if (file.length() > 128 * 1024) file.writeText("")
            file.appendText("${System.currentTimeMillis()} $message\n")
            scan(file)
            if (message.startsWith("SESSION_CLOSED") || message.startsWith("VIDEO_RENDERED count=1 ") || message.startsWith("FATAL")) {
                val snapshot = file.parentFile!!.resolve("report-${System.currentTimeMillis()}.log")
                snapshot.writeText(file.readText())
                scan(snapshot)
                file.parentFile?.listFiles { entry -> entry.name.startsWith("report-") && entry.name.endsWith(".log") }
                    ?.sortedByDescending { it.name }?.drop(4)?.forEach { it.delete() }
            }
        } catch (error: IOException) { failure(error) }
    }
}
