package io.github.wishledger.wishledger

import android.Manifest
import android.content.ComponentName
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.Resources
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.PowerManager
import android.os.SystemClock
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.Settings
import android.util.Log
import android.view.HapticFeedbackConstants
import org.json.JSONObject
import java.io.Writer
import java.util.Locale
import java.util.concurrent.Executors

/** 页面要手机做的事，页面那一头是 `api.js` 的 `shell`。权限都由用户在系统里给，这里只问和打开那一页。 */
class Shell(private val at: MainActivity) {
    private val files by lazy { at.applicationContext.contentResolver }
    private var picking: ((JSONObject) -> Unit)? = null
    private var choosing: ((Array<Uri>?) -> Unit)? = null
    /** 用户选的位置可能在网盘上，写起来慢。 */
    private val writer = Executors.newSingleThreadExecutor()
    /** 正在写的文件，只在 `writer` 上用。 */
    private var out: Pair<Uri, Writer>? = null
    private val none = JSONObject()
    private var askedAt = 0L
    private var snap: Snap? = null

    /**
     * 正开着相机或相册。`place`：页面说的，放回哪里；`file`：相机拍到哪一个里，相册的没有。
     * `back`：页面重新开过，原来等着的不在了，回答时把 `place` 也还给它。
     */
    private inner class Snap(val place: String, val file: String?, var back: Boolean, var done: ((JSONObject) -> Unit)?) {
        var answer: JSONObject? = null

        /** 有了结果，也有人等着，才回答。 */
        fun settle() {
            val tell = done ?: return
            val got = answer ?: return
            if (snap == this) snap = null
            tell(if (back) got.put("place", place) else got)
        }
    }

    fun asked(what: String, args: JSONObject, done: (JSONObject) -> Unit) {
        when (what) {
            "status" -> done(status())
            "ask" -> {
                ask(args.getString("what"))
                done(none)
            }
            "explained" -> {
                Choices.setExplained(at)
                done(none)
            }
            "keep" -> {
                Choices.setKeep(at, args.getBoolean("on"))
                // 和别的设备连不连着，也看它
                Core.tellNow()
                // 关掉时也是它自己看：手头的做完才停
                KeepService.start(at)
                done(none)
            }
            "bars" -> {
                at.bars(Color.rgb(args.getInt("red"), args.getInt("green"), args.getInt("blue")), args.getBoolean("dark"))
                done(none)
            }
            "back" -> {
                at.backs(args.getBoolean("on"))
                if (args.optBoolean("leave")) at.moveTaskToBack(true)
                done(none)
            }
            "feel" -> {
                feel(args.getString("kind"))
                done(none)
            }
            "ready" -> {
                at.shown()
                done(none)
            }
            // 系统从壁纸取的颜色里最主要的一种；有的手机没有，就空着
            "wallpaper" -> done(
                try {
                    val c = at.getColor(android.R.color.system_accent1_600)
                    JSONObject().put("color", String.format(Locale.ROOT, "#%06x", c and 0xffffff))
                } catch (_: Resources.NotFoundException) {
                    none
                },
            )
            // 打开另一台设备，在单独的窗口里；`ask` 是那里等着批准的一个
            "device" -> {
                FarActivity.open(at, args.getString("device"), args.optString("ask"))
                done(none)
            }
            "restart" -> {
                Core.restart()
                done(none)
            }
            // 存成文件：先选好放哪里，再一段段写，最后说写完了
            "save" -> pick(args.getString("name"), done)
            "write" -> writer.execute {
                done(saved(works { checkNotNull(out) { "没有打开的文件" }.second.write(args.getString("text")) }))
            }
            "end" -> writer.execute { done(saved(end(args.getBoolean("ok")))) }
            "share" -> share(args.getString("name"), args.getString("text"), done)
            "received" -> done(Received.take())
            "photo" -> photo(args.getString("from") == "camera", args.getString("place"), done)
            // 页面刚打开时来问：上次开着相机时，页面是不是被收回过
            "photo-back" -> snap?.let {
                it.back = true
                it.done = done
                it.settle()
            } ?: done(none)
            // 下载并安装新版本。只说做什么、是哪一版
            "update" -> Update.asked(at, args, done)
            "browse" -> done(JSONObject().put("opened", browse(args.getString("page"))))
            else -> Log.w("wishledger", "页面要的事做不了：$what")
        }
    }

    /** 只有这几种，用系统的触感：用户在系统里关了就不震，也不用要权限。 */
    private fun feel(kind: String) {
        val switches = Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE
        val how = when (kind) {
            "on" -> if (switches) HapticFeedbackConstants.TOGGLE_ON else HapticFeedbackConstants.CLOCK_TICK
            "off" -> if (switches) HapticFeedbackConstants.TOGGLE_OFF else HapticFeedbackConstants.CLOCK_TICK
            "pick" -> HapticFeedbackConstants.CLOCK_TICK
            "hold" -> HapticFeedbackConstants.LONG_PRESS
            "done" -> HapticFeedbackConstants.CONFIRM
            "error" -> HapticFeedbackConstants.REJECT
            else -> return
        }
        at.window.decorView.performHapticFeedback(how)
    }

    private fun status() = JSONObject()
        .put("files", Environment.isExternalStorageManager())
        .put("notifications", Notes.allowed(at))
        .put("local", local())
        .put("exact", Alarms.exact(at))
        .put("battery", at.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(at.packageName))
        .put("keep", Choices.keep(at))
        .put("explained", Choices.explained(at))
        .put("stopped", Choices.stopped(at))
        .put("maker", Build.MANUFACTURER)
        .put("failure", Core.failure ?: JSONObject.NULL)

    /** 能不能连同一个 Wi-Fi 下的别的机器。Android 17 起才要用户另外许可。 */
    private fun local() = Build.VERSION.SDK_INT < Build.VERSION_CODES.CINNAMON_BUN ||
        at.checkSelfPermission(LOCAL) == PackageManager.PERMISSION_GRANTED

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
                else request(NOTIFY, ASK_NOTIFY)
            // 给过了又来打开的，是想收回；拒绝过两次的见 `answered`
            "local" -> if (local()) open() else request(LOCAL, ASK_LOCAL)
        }
    }

    private fun request(permission: String, code: Int) {
        askedAt = SystemClock.elapsedRealtime()
        at.requestPermissions(arrayOf(permission), code)
    }

    /** 拒绝过两次系统就不再问，马上回答“不许”，只能到设置里打开。 */
    fun answered(code: Int, yes: Boolean) {
        if (yes || SystemClock.elapsedRealtime() - askedAt >= 700) return
        when (code) {
            ASK_NOTIFY -> notificationSettings()
            ASK_LOCAL -> open()
        }
    }

    private fun notificationSettings() =
        open(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, at.packageName))

    /** 有的手机没有其中一页，就打开后面的，最后是这个 app 的那一页。 */
    private fun open(vararg pages: Intent) {
        val last = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", at.packageName, null))
        for (page in pages.toList() + last) if (runCatching { at.startActivity(page) }.isSuccess) return
    }

    /** 用浏览器打开一版的下载页。别的网址都不去。 */
    private fun browse(page: String): Boolean {
        if (!RELEASE.matches(page)) return false
        val i = Intent(Intent.ACTION_VIEW, Uri.parse(page)).addCategory(Intent.CATEGORY_BROWSABLE)
        return runCatching { at.startActivity(i) }.isSuccess
    }

    /** 打开系统的分享面板，交给谁由用户选。 */
    private fun share(name: String, text: String, done: (JSONObject) -> Unit) = writer.execute {
        val offer = runCatching { SharedFiles.offer(at, name, text) }.onFailure { Log.w("wishledger", "分享不了", it) }.getOrNull()
        // 收件的也有我们自己，不用列出来
        offer?.putExtra(Intent.EXTRA_EXCLUDE_COMPONENTS, arrayOf(ComponentName(at, MainActivity::class.java)))
        at.runOnUiThread {
            done(JSONObject().put("shared", offer != null && runCatching { at.startActivity(offer) }.isSuccess))
        }
    }

    private fun pick(name: String, done: (JSONObject) -> Unit) {
        picked(null)
        picking = done
        val i = Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
            // 说成别的类型系统会改扩展名
            .setType("application/octet-stream").putExtra(Intent.EXTRA_TITLE, name)
        if (runCatching { at.startActivityForResult(i, SAVE) }.isFailure) picked(null)
    }

    /** 用户选好了放哪里，`null` 是没有选。系统已经建好了空文件。 */
    fun picked(to: Uri?) {
        val done = picking
        picking = null
        if (to == null) {
            done?.invoke(saved(false))
            return
        }
        writer.execute {
            end(false)
            // 选的时候界面重新开过，没有人要写了
            val ok = done != null && works { out = to to files.openOutputStream(to, "wt")!!.bufferedWriter() }
            if (!ok) drop(to)
            done?.invoke(saved(ok))
        }
    }

    /** 选一个文件给页面读，`done` 正好调用一次。 */
    fun choose(done: (Array<Uri>?) -> Unit) {
        opened(null)
        choosing = done
        // 有的文件管理器认不出 JSON，不限类型
        val i = Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
        if (runCatching { at.startActivityForResult(i, OPEN) }.isFailure) opened(null)
    }

    fun opened(file: Uri?) {
        val done = choosing ?: return
        choosing = null
        done(file?.let { arrayOf(it) })
    }

    /** 拍一张，或选一张。相机和相册都是系统的，不用权限。 */
    private fun photo(camera: Boolean, place: String, done: (JSONObject) -> Unit) {
        // 页面一次只拍一张，前一次的已经没有人等了
        snap?.file?.let { Photos.drop(at, it) }
        val name = if (camera) Photos.make(at) else null
        val s = Snap(place, name, false, done)
        snap = s
        val ways = if (name != null) listOf(Photos.camera(at, name))
        else listOf(
            Intent(MediaStore.ACTION_PICK_IMAGES).setType("image/*"),
            Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("image/*"),
        )
        if (ways.any { runCatching { at.startActivityForResult(it, PHOTO) }.isSuccess }) return
        name?.let { Photos.drop(at, it) }
        s.answer = JSONObject().put("error", if (camera) "这台手机上没有能拍照的 app" else "打不开相册")
        s.settle()
    }

    /** 相机、相册关了。`ok`：用户拍了、选了；`file`：选的是哪一张。 */
    fun shot(ok: Boolean, file: Uri?) {
        val s = snap ?: return
        writer.execute {
            val got = runCatching {
                when {
                    s.file != null -> Photos.take(at, s.file, ok) ?: JSONObject().apply { if (ok) put("error", "相机没有交回照片，请再拍一次") }
                    file != null -> Pictures.offer(files, file)
                    else -> JSONObject()
                }
            }.getOrElse {
                Log.w("wishledger", "照片读不了", it)
                JSONObject().put("error", "这张照片打不开，换一张试试")
            }
            at.runOnUiThread {
                s.answer = got
                s.settle()
            }
        }
    }

    /** 界面可能要被收回：相机、相册还开着的话，记下放回哪里。 */
    fun save(b: Bundle) {
        snap?.let { b.putBundle(SNAP, Bundle().apply { putString("place", it.place); putString("file", it.file) }) }
    }

    fun restore(b: Bundle) {
        val s = b.getBundle(SNAP) ?: return
        snap = Snap(s.getString("place") ?: return, s.getString("file"), true, null)
    }

    private fun saved(yes: Boolean) = JSONObject().put("saved", yes)

    private fun works(f: () -> Unit) = runCatching(f).onFailure { Log.w("wishledger", "存不了", it) }.isSuccess

    private fun drop(file: Uri) = quietly { DocumentsContract.deleteDocument(files, file) }

    /** 写完了；没有写完整的删掉。 */
    private fun end(ok: Boolean): Boolean {
        val (file, w) = out ?: return false
        out = null
        if (works { w.close() } && ok) return true
        drop(file)
        return false
    }

    /** 界面关了。 */
    fun close() {
        if (at.isFinishing) Update.stop(at)
        writer.execute { end(false) }
        writer.shutdown()
    }

    companion object {
        const val SAVE = 1
        const val ASK_NOTIFY = 2
        const val OPEN = 3
        const val PHOTO = 4
        const val ASK_LOCAL = 5
        private const val SNAP = "snap"
        /** 和核心的 `version::release_page` 拼出来的一样。 */
        private val RELEASE = Regex("https://github\\.com/[\\w-][\\w.-]*/[\\w-][\\w.-]*/releases/tag/dev-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}-[0-9a-f]{7}")
        private const val LOCAL = Manifest.permission.ACCESS_LOCAL_NETWORK
        private const val NOTIFY = Manifest.permission.POST_NOTIFICATIONS
    }
}
