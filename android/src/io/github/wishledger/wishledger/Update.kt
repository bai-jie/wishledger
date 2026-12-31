package io.github.wishledger.wishledger

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.system.ErrnoException
import android.system.OsConstants
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.lang.ref.WeakReference
import java.net.HttpURLConnection
import java.net.URL
import java.util.UUID
import javax.net.ssl.HttpsURLConnection

/**
 * 下载 wishledger 自己的新版本，核对过再请系统来装。只有用户在“关于”里点了才开始，一次只做一个。
 *
 * 页面只说是哪一版。网址由核心照固定的规则拼（`version.rs` 的 `Package`），这里再核对一遍；
 * 下来的东西在核对过之前都不可信。装不装由系统的窗口问用户，系统也会自己再核对签名。
 *
 * 除了写明的，都在主线程上。
 */
object Update {
    /** 现在约 30 MB。对方说的大小只用来显示进度。 */
    private const val MOST = 200L shl 20
    /** 下完以后，系统装的时候还要再存一两份。 */
    private const val SPARE = 100L shl 20
    private const val HOPS = 5
    private const val DONE = "io.github.wishledger.wishledger.INSTALLED"
    private val NAME = Regex("dev-[0-9]{4}-[0-9]{2}-[0-9]{2}-[0-9]{6}-[0-9a-f]{7}")
    private val ADDRESS = Regex("https://github\\.com/[\\w-][\\w.-]*/[\\w-][\\w.-]*/releases/download/($NAME)/wishledger-[0-9.]+-($NAME)-android-(arm64|x86_64)\\.apk")
    /** 发布的文件实际存在哪里，由 GitHub 转过去；后一个是以前用的。 */
    private val HOSTS = setOf("github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com")

    /** 给用户看的原因。 */
    private class Refused(why: String) : Exception(why)

    /** 做的这一次。取消、换成别的一版以后，它再说什么都不算，自己把文件删掉。 */
    private class Job(val name: String, val file: File) {
        @Volatile var stopped = false
        @Volatile var link: HttpURLConnection? = null
        @Volatile var got = 0L
        @Volatile var total = 0L
        @Volatile var session = 0
        /** 系统的确认窗口是什么时候打开的。 */
        var asked = 0L
    }

    private val main = Handler(Looper.getMainLooper())
    private var job: Job? = null
    private var state = "none"
    private var name = ""
    private var why = ""
    /** 系统的确认窗口要由开着的界面打开。 */
    private var screen = WeakReference<MainActivity>(null)
    private var listening = false

    private fun folder(c: Context) = File(c.cacheDir, "update")

    /** 上次没有来得及删的：进程刚启动时，以前的都没有用了。不要在主线程上。 */
    fun clean(c: Context, started: Long) {
        folder(c).listFiles()?.filter { it.lastModified() < started }?.forEach { it.delete() }
        val installer = c.packageManager.packageInstaller
        // 已经交给系统的，用户可能正看着确认窗口
        installer.mySessions.filter { !it.isCommitted && it.createdMillis < started }
            .forEach { quietly { installer.abandonSession(it.sessionId) } }
    }

    /** 页面要做的，见 `phone-update.js`。每次都回答现在到哪一步了。 */
    fun asked(at: MainActivity, args: JSONObject, done: (JSONObject) -> Unit) {
        screen = WeakReference(at)
        when (args.getString("do")) {
            "start" -> args.getString("name").takeIf { NAME.matches(it) }?.let {
                stop(at)
                name = it
                if (may(at)) begin(at) else state = "allow"
            }
            "allow" -> if (state == "allow") quietly {
                at.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.fromParts("package", at.packageName, null)))
            }
            "install" -> job?.takeIf { state == "ready" }?.let { install(at.applicationContext, it) }
            "stop" -> stop(at)
            // 用户点过“下载并安装”，允许以后接着做
            "look" -> when {
                state == "allow" && may(at) -> begin(at)
                // 确认窗口开着时轮不到我们。它没有了、系统也没说怎么样：从桌面点图标回来，系统就把它收走了
                state == "installing" && at.hasWindowFocus() && job?.let { it.asked > 0 && SystemClock.elapsedRealtime() - it.asked > 3000 } == true -> state = "ready"
            }
        }
        done(said())
    }

    private fun may(c: Context) = c.packageManager.canRequestPackageInstalls()

    private fun said() = JSONObject().put("state", state).put("name", name).put("why", why)
        .put("got", job?.got ?: 0).put("total", job?.total ?: 0)

    /** 取消，或界面关了。 */
    fun stop(c: Context) {
        val j = job
        job = null
        state = "none"
        if (j == null) return
        j.stopped = true
        val installer = c.applicationContext.packageManager.packageInstaller
        Thread {
            quietly { j.link?.disconnect() }
            if (j.session != 0) quietly { installer.abandonSession(j.session) }
            j.file.delete()
        }.start()
    }

    private fun fail(j: Job, text: String) {
        if (job != j) return
        job = null
        state = "failed"
        why = text
        Thread { j.file.delete() }.start()
    }

    private fun begin(at: MainActivity) {
        val c = at.applicationContext
        val j = Job(name, File(folder(c), "${UUID.randomUUID()}.apk"))
        job = j
        state = "downloading"
        Core.call("/api/command", JSONObject().put("command", "about").toString()) { r ->
            val from = r?.takeIf { it.status == 200 }?.let { address(it.body, j.name) }
            if (from == null) main.post { fail(j, "没有找到这一版给这台设备的包，点“检查更新”再看一次") }
            else Thread { fetch(c, j, from) }.start()
        }
    }

    /** 核心给的这一版的网址，要和我们知道的样子一致。 */
    private fun address(body: String, name: String): URL? = runCatching {
        val all = JSONObject(body).getJSONObject("ok").getJSONObject("data").getJSONObject("updates").getJSONArray("newer")
        val one = (0 until all.length()).map(all::getJSONObject).first { it.getString("name") == name }.getJSONArray("packages")
        val url = (0 until one.length()).map(one::getJSONObject).first { it.getString("kind") == "apk" }.getString("url")
        val (_, folder, file) = checkNotNull(ADDRESS.matchEntire(url)).groupValues
        check(folder == name && file == name)
        URL(url)
    }.onFailure { Log.w("wishledger", "没有这一版的网址", it) }.getOrNull()

    /** 在自己的线程上。 */
    private fun fetch(c: Context, j: Job, from: URL) {
        val wrong = try {
            download(c, j, from)
            main.post { if (job == j) state = "checking" }
            check(c, j)
            null
        } catch (e: Refused) {
            e.message
        } catch (e: Exception) {
            Log.w("wishledger", "新版本没有下好", e)
            if (generateSequence<Throwable>(e) { it.cause }.any { it is ErrnoException && it.errno == OsConstants.ENOSPC }) FULL
            else if (e is IOException) "网络断了或太慢，没有下完。下了一半的已经删掉，换个网络再试"
            else "没有下好，再试一次"
        }
        if (j.stopped) j.file.delete()
        main.post {
            if (job != j) return@post
            if (wrong != null) return@post fail(j, wrong)
            state = "ready"
            // 离开了就等用户回来再点“安装”，不在后台弹窗口
            if (screen.get()?.hasWindowFocus() == true) install(c, j)
        }
    }

    private fun trusted(u: URL) = u.protocol == "https" && u.host in HOSTS && u.port in setOf(-1, 443) && u.userInfo == null

    private fun download(c: Context, j: Job, from: URL) {
        var url = from
        repeat(HOPS) {
            if (!trusted(url)) throw Refused("下载被转到了不认识的地方，没有下载")
            val link = url.openConnection() as HttpsURLConnection
            j.link = link
            try {
                link.instanceFollowRedirects = false
                link.connectTimeout = 20_000
                link.readTimeout = 30_000
                link.useCaches = false
                link.setRequestProperty("User-Agent", "wishledger")
                link.setRequestProperty("Accept-Encoding", "identity")
                if (j.stopped) throw IOException("取消了")
                when (val code = link.responseCode) {
                    200 -> {
                        val total = link.contentLengthLong
                        if (total > MOST) throw Refused(HUGE)
                        val room = c.cacheDir.apply { mkdirs() }.usableSpace
                        if (room < maxOf(total, 0) * 2 + SPARE) throw Refused(FULL)
                        j.total = total
                        return link.inputStream.use { save(j, it, total) }
                    }
                    301, 302, 303, 307, 308 -> url = URL(url, link.getHeaderField("Location") ?: throw IOException("没有说转到哪里"))
                    404 -> throw Refused("这一版已经不在了，可能有更新的，点“检查更新”再看一次")
                    else -> throw Refused("github.com 出错了（$code），稍后再试")
                }
            } finally {
                link.disconnect()
            }
        }
        throw Refused("下载的地方一直在转，没有下载")
    }

    private fun save(j: Job, from: InputStream, total: Long) {
        j.file.parentFile!!.mkdirs()
        j.file.outputStream().use { to ->
            val part = ByteArray(1 shl 16)
            while (true) {
                val n = from.read(part)
                if (j.stopped) throw IOException("取消了")
                if (n < 0) break
                if (j.got + n > MOST) throw Refused(HUGE)
                to.write(part, 0, n)
                j.got += n
            }
        }
        if (total >= 0 && j.got != total) throw IOException("没有收完")
    }

    /** 是不是我们自己的、和已装的这一份同一个签名的、这一版的。不是就不交给系统。 */
    private fun check(c: Context, j: Job) {
        val flags = PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong())
        val ours = c.packageManager.getPackageInfo(c.packageName, flags)
        val it = c.packageManager.getPackageArchiveInfo(j.file.path, flags) ?: throw Refused("下来的不是能装的包，已经删掉")
        if (it.packageName != c.packageName) throw Refused("下来的不是 wishledger，已经删掉")
        val signers = signers(it)
        if (signers.isEmpty() || signers != signers(ours)) {
            throw Refused("它的签名和现在装着的不一样，不能装在上面，已经删掉。可能不是同一个来源的，也可能现在这一份是临时签名的")
        }
        if (it.longVersionCode < ours.longVersionCode) throw Refused("它比现在装着的还旧，已经删掉")
        if (it.versionName?.endsWith("-${j.name}") != true) throw Refused("下来的不是这一版，已经删掉")
    }

    private fun signers(p: PackageInfo) = p.signingInfo?.apkContentsSigners.orEmpty().map { it.toCharsString() }.toSet()

    /** 经安装会话交给系统：文件不经过别的 app。系统会问用户。 */
    private fun install(c: Context, j: Job) {
        state = "installing"
        listen(c)
        val installer = c.packageManager.packageInstaller
        val last = j.session
        j.session = 0
        j.asked = 0
        Thread {
            var id = 0
            if (last != 0) quietly { installer.abandonSession(last) }
            try {
                val how = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
                how.setAppPackageName(c.packageName)
                how.setSize(j.file.length())
                how.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_REQUIRED)
                id = installer.createSession(how)
                j.session = id
                installer.openSession(id).use { s ->
                    s.openWrite("wishledger.apk", 0, j.file.length()).use { to ->
                        j.file.inputStream().use { it.copyTo(to) }
                        s.fsync(to)
                    }
                    // 系统要往里填结果，所以是可变的；只送到这个 app
                    val tell = PendingIntent.getBroadcast(
                        c, id, Intent(DONE).setPackage(c.packageName),
                        PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                    )
                    if (j.stopped) throw IOException("取消了")
                    s.commit(tell.intentSender)
                }
            } catch (e: Exception) {
                Log.w("wishledger", "没有交给系统", e)
                if (id != 0) quietly { installer.abandonSession(id) }
                main.post { fail(j, "没有交给系统安装，可能是空间不够，再试一次") }
            }
        }.start()
    }

    private fun listen(c: Context) {
        if (listening) return
        listening = true
        c.registerReceiver(object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) = answered(i)
        }, IntentFilter(DONE), Context.RECEIVER_NOT_EXPORTED)
    }

    /** 系统说这次安装怎么样了。 */
    private fun answered(i: Intent) {
        val j = job ?: return
        if (i.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, 0) != j.session) return
        when (val got = i.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                val ask = i.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                val at = screen.get()?.takeIf { it.hasWindowFocus() }
                if (ask != null && at != null && runCatching { at.startActivity(ask) }.isSuccess) {
                    j.asked = SystemClock.elapsedRealtime()
                    return
                }
                state = "ready"
                quietly { j.let { screen.get()?.packageManager?.packageInstaller?.abandonSession(it.session) } }
            }
            // 装好时多半已经被系统关掉了，重新启动时再删
            PackageInstaller.STATUS_SUCCESS -> screen.get()?.let(::stop)
            PackageInstaller.STATUS_FAILURE_ABORTED -> state = "ready"
            else -> {
                Log.w("wishledger", "系统没有装：$got ${i.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)}")
                fail(j, when (got) {
                    PackageInstaller.STATUS_FAILURE_STORAGE -> FULL
                    PackageInstaller.STATUS_FAILURE_BLOCKED -> "这台手机不许装它，可能是系统的安全设置或管理员拦下的"
                    PackageInstaller.STATUS_FAILURE_CONFLICT, PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> "系统说它和这台手机或现在装着的合不来，没有装"
                    else -> "系统没有装上，再试一次"
                })
            }
        }
    }

    private const val FULL = "手机上的空间不够，先腾出几百 MB 再试"
    private const val HUGE = "对方给的文件太大，不像安装包，没有下载"
}
