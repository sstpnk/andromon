package dev.andromon.client

import android.app.Activity
import android.app.AlertDialog
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.widget.TextView
import dev.andromon.core.*
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowAlertDialog
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [28], qualifiers = "w960dp-h600dp-land-mdpi", application = android.app.Application::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class ClientUiTest {
    private fun activity(): Activity = Robolectric.buildActivity(Activity::class.java).setup().get().apply { setTheme(R.style.AppTheme) }
    private fun descendants(view: View): List<View> = listOf(view) + if (view is ViewGroup) (0 until view.childCount).flatMap { descendants(view.getChildAt(it)) } else emptyList()
    private fun click(view: View, label: String) {
        var target = descendants(view).first { it.contentDescription?.toString() == label || it is TextView && it.text.toString() == label }
        while (!target.isClickable && target.parent is View) target = target.parent as View
        assertTrue("Clickable target: $label", target.isClickable)
        target.performClick()
    }
    private fun screenshot(view: View, name: String, width: Int = 960, height: Int = 600) {
        shadowOf(Looper.getMainLooper()).idle()
        view.measure(View.MeasureSpec.makeMeasureSpec(width, View.MeasureSpec.EXACTLY), View.MeasureSpec.makeMeasureSpec(height, View.MeasureSpec.EXACTLY))
        view.layout(0, 0, width, height)
        shadowOf(Looper.getMainLooper()).idle()
        val bitmap = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        view.draw(Canvas(bitmap))
        val path = File("build/ui-previews/$name.png").apply { parentFile!!.mkdirs() }
        path.outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }; bitmap.recycle()
    }
    @Test fun listSettingsAndAddressEditorKeepCompactControls() {
        val activity = activity(); val client = SessionClient(activity)
        val pane = ConnectionPane(activity, client, ConnectionMode.WIFI, { _, _ -> }, {}, {}, {})
        activity.setContentView(pane)
        pane.hosts(listOf(Host("preview", "IGNIS", Endpoint("192.168.1.13"), true)), "Найден 1 компьютер")
        screenshot(pane, "connection-dark")
        assertTrue(descendants(pane).filterIsInstance<TextView>().any { it.text.toString() == "IGNIS" })
        click(pane, "Переключить светлую и тёмную тему")
        screenshot(pane, "connection-light")
        click(pane, "Настройки приложения")
        val settings = ShadowAlertDialog.getLatestAlertDialog()
        val version = descendants(settings.window!!.decorView).filterIsInstance<TextView>().first { it.text.toString() == "Версия v${BuildConfig.VERSION_NAME}" }
        assertTrue(version.isClickable)
        screenshot(settings.window!!.decorView, "application-settings", 480, 430)
        settings.dismiss(); click(pane, "По IP")
        val manual = ShadowAlertDialog.getLatestAlertDialog()
        val editor = descendants(manual.window!!.decorView).filterIsInstance<android.widget.EditText>().single()
        editor.setText("192.168.42.2"); assertEquals("192.168.42.2", editor.text.toString())
        manual.dismiss(); pane.close(); client.close()
    }
    @Test fun commandsHaveTwoRowsAndOverlayKeepsComputerName() {
        val activity = activity(); val client = SessionClient(activity)
        val pane = StreamPane(activity, client) {}; activity.setContentView(pane)
        pane.update(ClientState(phase = Phase.STREAMING, host = "IGNIS", width = 1280, height = 800, fps = 30, mediaTransport = "UDP"))
        screenshot(pane, "stream-overlay")
        click(pane, "Открыть меню сеанса")
        val popup = org.robolectric.shadows.ShadowApplication.getInstance().latestPopupWindow
        click(popup.contentView, "Отправить команды")
        val dialog = ShadowAlertDialog.getLatestAlertDialog()
        screenshot(dialog.window!!.decorView, "commands", 420, 350)
        val labels = descendants(dialog.window!!.decorView).filterIsInstance<TextView>()
        val right = labels.first { it.text.toString() == "Правая кнопка" }
        val esc = labels.first { it.text.toString() == "Esc" }
        val win = labels.first { it.text.toString() == "Win" }
        assertSame(esc.parent, win.parent); assertNotSame(right.parent, esc.parent)
        assertTrue(esc.top == win.top)
        dialog.dismiss(); click(pane, "Открыть меню сеанса")
        click(org.robolectric.shadows.ShadowApplication.getInstance().latestPopupWindow.contentView, "Настройка плашки")
        val overlay = ShadowAlertDialog.getLatestAlertDialog()
        screenshot(overlay.window!!.decorView, "overlay-settings", 480, 380)
        click(overlay.window!!.decorView, "Показать детали подключения")
        assertTrue(descendants(pane).filterIsInstance<TextView>().any { it.text.toString() == "IGNIS" })
        pane.close(); client.close()
    }
    @Test fun updateOfferOnlyOpensFixedGithubPageAfterClick() {
        val activity = activity(); val ui = AppUi(activity)
        val link = ui.text("Версия v${BuildConfig.VERSION_NAME}")
        val updates = AppUpdates(ui, { ReleaseVersion(0, 2, 0) }, Dispatchers.Unconfined)
        updates.check(link); shadowOf(Looper.getMainLooper()).idle()
        val offer = ShadowAlertDialog.getLatestAlertDialog()
        assertTrue(descendants(offer.window!!.decorView).filterIsInstance<TextView>().any { it.text.toString() == "Доступна версия v0.2.0" })
        assertNull(shadowOf(activity).nextStartedActivity)
        click(offer.window!!.decorView, "Открыть GitHub")
        assertEquals("https://github.com/sstpnk/andromon/releases/latest", shadowOf(activity).nextStartedActivity.data.toString())
        assertTrue(link.isEnabled); updates.close()
    }
    @Test fun currentVersionAndLookupFailureNeverOpenBrowser() {
        val activity = activity(); val ui = AppUi(activity)
        val link = ui.text("Версия v${BuildConfig.VERSION_NAME}")
        for ((lookup, expected) in listOf<Pair<() -> ReleaseVersion, String>>(
            ({ checkNotNull(ReleaseVersion.parse(BuildConfig.VERSION_NAME)) }) to "Обновлений нет",
            ({ throw java.io.IOException("Нет подключения к интернету") }) to "Не удалось проверить обновления")) {
            val updates = AppUpdates(ui, lookup, Dispatchers.Unconfined)
            updates.check(link); shadowOf(Looper.getMainLooper()).idle()
            val dialog = ShadowAlertDialog.getLatestAlertDialog()
            assertTrue(descendants(dialog.window!!.decorView).filterIsInstance<TextView>().any { it.text.toString() == expected })
            assertNull(shadowOf(activity).nextStartedActivity); assertTrue(link.isEnabled)
            updates.close()
        }
    }
    @Test @Config(qualifiers = "w320dp-h640dp-port-mdpi")
    fun narrowConnectionAndWifiWarningFit() {
        val activity = activity(); val client = SessionClient(activity)
        val pane = ConnectionPane(activity, client, ConnectionMode.WIFI, { _, _ -> }, {}, {}, {})
        activity.setContentView(pane)
        pane.hosts(listOf(Host("preview", "IGNIS", Endpoint("192.168.1.13"), true)), "Найден 1 компьютер")
        screenshot(pane, "connection-narrow", 320, 640)
        val locations = IntArray(2)
        for (button in descendants(pane).filterIsInstance<android.widget.Button>().filter { it.visibility == View.VISIBLE && it.isShown }) {
            button.getLocationInWindow(locations)
            assertTrue("Left edge: ${button.text}", locations[0] >= 0)
            assertTrue("Right edge: ${button.text}", locations[0]+button.width <= 320)
        }
        val wifi = activity.applicationContext.getSystemService(android.content.Context.WIFI_SERVICE) as android.net.wifi.WifiManager
        wifi.isWifiEnabled = false
        activity.sendBroadcast(android.content.Intent(android.net.wifi.WifiManager.WIFI_STATE_CHANGED_ACTION))
        shadowOf(Looper.getMainLooper()).idle()
        assertTrue(descendants(pane).filterIsInstance<TextView>().any { it.text.toString() == "Wi-Fi на планшете выключен" && it.isShown })
        screenshot(pane, "wifi-off-narrow", 320, 800)
        pane.close(); client.close()
    }
    @Test @Config(sdk = [23], qualifiers = "w960dp-h600dp-land-mdpi")
    @GraphicsMode(GraphicsMode.Mode.LEGACY)
    fun android6KeepsNativeAddressEditingAndThemedDialogs() {
        val activity = activity(); val client = SessionClient(activity)
        val pane = ConnectionPane(activity, client, ConnectionMode.USB, { _, _ -> }, {}, {}, {})
        activity.setContentView(pane)
        click(pane, "По IP")
        val manual = ShadowAlertDialog.getLatestAlertDialog()
        val input = descendants(manual.window!!.decorView).filterIsInstance<android.widget.EditText>().single()
        input.setText("192.168.42.2"); input.text.delete(11, 12); input.text.append("2")
        assertEquals("192.168.42.2", input.text.toString())
        manual.dismiss(); click(pane, "Настройки приложения")
        val settings = ShadowAlertDialog.getLatestAlertDialog()
        assertTrue(descendants(settings.window!!.decorView).filterIsInstance<TextView>().any { it.text.toString() == "Версия v${BuildConfig.VERSION_NAME}" && it.isClickable })
        pane.close(); client.close()
    }
}
