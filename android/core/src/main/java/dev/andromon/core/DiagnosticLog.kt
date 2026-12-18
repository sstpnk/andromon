package dev.andromon.core

import android.content.Context
import android.media.MediaScannerConnection
import android.os.Build
import android.util.Log
import java.io.IOException

/** Local, bounded diagnostics: never pass protocol payloads, PINs, tokens or private keys here. */
class DiagnosticLog(private val context: Context) {
    companion object {
        private val lock = Any()
        fun isEnabled(context: Context): Boolean = context.getSharedPreferences("diagnostics", Context.MODE_PRIVATE).getBoolean("enabled", false)
        fun setEnabled(context: Context, enabled: Boolean) = synchronized(lock) {
            if (!context.getSharedPreferences("diagnostics", Context.MODE_PRIVATE).edit().putBoolean("enabled", enabled).commit()) {
                throw IOException("Не удалось сохранить настройку журналов")
            }
            if (enabled) DiagnosticLog(context).record("LOGGING_ENABLED")
        }
    }
    private val writer = DiagnosticWriter(lock, { isEnabled(context) },
        { context.getExternalFilesDir(null) ?: context.filesDir },
        { Log.i("Andromon", it) },
        { file -> MediaScannerConnection.scanFile(context, arrayOf(file.absolutePath), arrayOf("text/plain"), null) },
        { error -> Log.w("Andromon", "Local diagnostic log unavailable", error) })
    init {
        if (isEnabled(context)) {
            @Suppress("DEPRECATION") val version = context.packageManager.getPackageInfo(context.packageName, 0).versionName
            record("APP_START app=$version model=${Build.MODEL} sdk=${Build.VERSION.SDK_INT} android=${Build.VERSION.RELEASE}")
        }
    }

    fun record(message: String) = writer.record(message)
}
