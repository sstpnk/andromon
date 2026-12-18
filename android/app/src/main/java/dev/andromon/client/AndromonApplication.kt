package dev.andromon.client

import android.app.Application
import dev.andromon.core.DiagnosticLog

class AndromonApplication : Application() {
    override fun onCreate() {
        super.onCreate()
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        val diagnostics = DiagnosticLog(this)
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            if (DiagnosticLog.isEnabled(this)) diagnostics.record("FATAL thread=${thread.name}\n${error.stackTraceToString()}")
            previous?.uncaughtException(thread, error)
        }
    }
}
