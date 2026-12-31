package dev.andromon.client

import android.app.AlertDialog
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.SystemClock
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import dev.andromon.core.ReleaseVersion
import kotlinx.coroutines.*
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.URL
import javax.net.ssl.HttpsURLConnection

/** Explicit version-link check only; APK download and installation remain in the browser. */
class AppUpdates(private val ui: AppUi,
                 private val lookup: (() -> ReleaseVersion)? = null,
                 private val io: CoroutineDispatcher = Dispatchers.IO) : AutoCloseable {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var checking = false
    private var dialog: AlertDialog? = null

    fun check(link: TextView) {
        if (checking) return
        checking = true; link.isEnabled = false; link.text = "Проверка обновлений…"
        scope.launch {
            try {
                val latest = withContext(io) { lookup?.invoke() ?: latest() }
                val current = checkNotNull(ReleaseVersion.parse(BuildConfig.VERSION_NAME))
                val newer = latest > current
                show(if (newer) "Доступна версия v$latest" else "Обновлений нет",
                    if (newer) "Открыть GitHub Releases для скачивания Android-клиента?" else "Установлена актуальная версия v${BuildConfig.VERSION_NAME}.", newer)
            } catch (cancelled: CancellationException) { throw cancelled }
            catch (error: Exception) { show("Не удалось проверить обновления", error.message ?: "Проверьте интернет и повторите позже.") }
            finally { checking = false; link.isEnabled = true; link.text = "Версия v${BuildConfig.VERSION_NAME}" }
        }
    }
    private fun show(title: String, message: String, newer: Boolean = false) {
        dialog?.dismiss()
        dialog = ui.modal(title, done = !newer) { body, window ->
            body.addView(ui.text(message, secondary = true))
            if (newer) body.addView(ui.row().apply {
                gravity = android.view.Gravity.END; setPadding(0, ui.dp(20), 0, 0)
                addView(ui.button("Позже", plain = true) { window.dismiss() }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = ui.dp(8) })
                addView(ui.button("Открыть GitHub", primary = true) { window.dismiss(); openRelease() })
            })
        }
    }
    private fun openRelease() {
        try { ui.context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(RELEASE_PAGE))) }
        catch (_: ActivityNotFoundException) { Toast.makeText(ui.context, "Не найден браузер для открытия GitHub.", Toast.LENGTH_LONG).show() }
    }
    private fun latest(): ReleaseVersion {
        val connection = URL(RELEASE_API).openConnection() as HttpsURLConnection
        try {
            connection.connectTimeout = 5000; connection.readTimeout = 5000
            connection.instanceFollowRedirects = false
            connection.setRequestProperty("User-Agent", "Andromon Android/${BuildConfig.VERSION_NAME}")
            connection.setRequestProperty("Accept", "application/vnd.github+json")
            connection.setRequestProperty("X-GitHub-Api-Version", "2022-11-28")
            val status = connection.responseCode
            if (status != 200) throw IOException(when (status) {
                404 -> "Релизы недоступны. Репозиторий может быть закрыт или ещё не содержать релизов."
                403, 429 -> "GitHub временно ограничил запросы. Повторите позже."
                else -> "GitHub HTTP $status. Повторите позже."
            })
            val deadline = SystemClock.elapsedRealtime() + 15000
            val bytes = ByteArrayOutputStream()
            connection.inputStream.use { input ->
                val buffer = ByteArray(8192)
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    if (bytes.size() + count > 256 * 1024 || SystemClock.elapsedRealtime() > deadline) throw IOException("Превышен лимит ответа GitHub.")
                    bytes.write(buffer, 0, count)
                }
            }
            return ReleaseVersion.fromRelease(bytes.toString("UTF-8"))
        } finally { connection.disconnect() }
    }
    override fun close() { scope.cancel(); dialog?.dismiss(); dialog = null }
    companion object {
        private const val RELEASE_API = "https://api.github.com/repos/sstpnk/andromon/releases/latest"
        private const val RELEASE_PAGE = "https://github.com/sstpnk/andromon/releases/latest"
    }
}
