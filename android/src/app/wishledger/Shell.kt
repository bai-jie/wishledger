package app.wishledger

import android.Manifest
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import org.json.JSONObject

/** 页面要手机做的事，页面那一头是 `api.js` 的 `shell`。权限都由用户在系统里给，这里只问和打开那一页。 */
class Shell(private val at: MainActivity) {
    private var saving: Pair<String, (JSONObject) -> Unit>? = null
    private val none = JSONObject()

    fun asked(what: String, args: JSONObject, done: (JSONObject) -> Unit) {
        when (what) {
            "status" -> done(status())
            "ask" -> {
                ask(args.getString("what"))
                done(none)
            }
            "keep" -> {
                Choices.setKeep(at, args.getBoolean("on"))
                // 关掉时也是它自己看：手头的做完才停
                KeepService.start(at)
                done(none)
            }
            "save" -> save(args.getString("name"), args.getString("text"), done)
            else -> Log.w("wishledger", "页面要的事做不了：$what")
        }
    }

    private fun status() = JSONObject()
        .put("files", Environment.isExternalStorageManager())
        .put("notifications", at.getSystemService(NotificationManager::class.java).areNotificationsEnabled())
        .put("exact", Alarms.exact(at))
        .put("battery", at.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(at.packageName))
        .put("keep", Choices.keep(at))
        .put("stopped", Choices.stopped(at))
        .put("maker", Build.MANUFACTURER)

    private fun ask(what: String) {
        val us = Uri.fromParts("package", at.packageName, null)
        when (what) {
            "files" -> open(
                Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, us),
                Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION),
            )
            "exact" -> open(Intent(Settings.ACTION_REQUEST_SCHEDULE_EXACT_ALARM, us))
            "battery" -> open(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, us),
                Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS),
            )
            "notifications" ->
                if (at.checkSelfPermission(NOTIFY) == PackageManager.PERMISSION_GRANTED) notificationSettings()
                else at.requestPermissions(arrayOf(NOTIFY), ASK_NOTIFY)
        }
    }

    /** 拒绝过两次系统就不再问，只能到设置里打开。 */
    fun answered(code: Int, yes: Boolean) {
        if (code == ASK_NOTIFY && !yes && !at.shouldShowRequestPermissionRationale(NOTIFY)) notificationSettings()
    }

    private fun notificationSettings() =
        open(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, at.packageName))

    /** 有的手机没有其中一页，就打开后面的，最后是这个 app 的那一页。 */
    private fun open(vararg pages: Intent) {
        val last = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", at.packageName, null))
        for (page in pages.toList() + last) if (runCatching { at.startActivity(page) }.isSuccess) return
    }

    private fun save(name: String, text: String, done: (JSONObject) -> Unit) {
        saved(null)
        saving = text to done
        val pick = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
            // 说成别的类型系统会改扩展名
            .setType("application/octet-stream").putExtra(Intent.EXTRA_TITLE, name)
        if (runCatching { at.startActivityForResult(pick, SAVE) }.isFailure) saved(null)
    }

    /** 用户选好了放哪里，`null` 是没有选。 */
    fun saved(to: Uri?) {
        val (text, done) = saving ?: return
        saving = null
        val ok = to != null && runCatching {
            at.contentResolver.openOutputStream(to, "wt")!!.use { it.write(text.toByteArray()) }
        }.onFailure { Log.w("wishledger", "存不了", it) }.isSuccess
        done(JSONObject().put("saved", ok))
    }

    companion object {
        const val SAVE = 1
        const val ASK_NOTIFY = 2
        private const val NOTIFY = Manifest.permission.POST_NOTIFICATIONS
    }
}
