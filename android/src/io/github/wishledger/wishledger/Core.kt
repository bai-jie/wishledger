package io.github.wishledger.wishledger

import android.content.Context
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Base64
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.Writer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread

/** 失败了也不要紧，别处会知道。 */
inline fun quietly(f: () -> Unit) {
    try {
        f()
    } catch (e: Exception) {
        Log.d("wishledger", "没有做成", e)
    }
}

/** 核心对一个请求的回答。 */
class Reply(val status: Int, val kind: String, val headers: Map<String, String>, val body: String, private val base64: Boolean) {
    /** 页面的文件不都是文字，如画布的引擎。 */
    fun bytes(): ByteArray = if (base64) Base64.decode(body, Base64.DEFAULT) else body.toByteArray()
}

/** 有没有在做的，和下一次定时。 */
class CoreState(val busy: Boolean, val next: Long?) {
    /** 到点的都做完了。 */
    fun done(): Boolean = !busy && (next == null || next > System.currentTimeMillis())
}

/** 正在升级数据，见 `crates/core/src/migrate/told.rs`。 */
class Upgrade(val stage: String, val again: Boolean, val since: Long)

/** 用户选的外观里，网页还用不了时用得上的。`dark`：用户定了深色或浅色。 */
class Look(val dark: Boolean?, val plain: Boolean)

/** 为什么不在运行。 */
enum class Trouble {
    /** 启动不了，或老是自己停 */
    STOPPED,
    /** 升级没有成功，数据没有动 */
    REFUSED,
    /** 升级时中途停了 */
    CUT,
}

/**
 * 核心进程：`libwishledger.so __android`，经标准输入输出说话，格式见 `crates/cli/src/android.rs`。
 *
 * 有人需要（界面、服务、后台任务）才开着，都不需要了过一会儿就让它退出。除了 [page]、[call] 和往里写，
 * 都只在主线程上用。
 */
object Core {
    /** 没有人需要以后再开多久：用户可能马上回来。 */
    private const val LINGER = 20_000L
    /** 十分钟里自己停了几次就不再重新启动。 */
    private const val RETRIES = 3
    private const val WINDOW = 600_000L
    const val STOPPED = "应用现在不能定时运行，过一会儿会再试。点这里看原因。"

    private class Running(val process: Process, val input: Writer) {
        /** 排着队写，管道满了也不耽误别的线程。 */
        val writer: ExecutorService = Executors.newSingleThreadExecutor()
        val asked = ConcurrentHashMap<Long, (Reply?) -> Unit>()
        @Volatile var ended = false
        /** 我们让它退出的。 */
        @Volatile var told = false
    }

    private lateinit var context: Context
    private val main = Handler(Looper.getMainLooper())
    private val ids = AtomicLong()
    private val needed = mutableSetOf<Any>()
    private val listeners = mutableMapOf<Any, () -> Unit>()
    private val stops = ArrayDeque<Long>()
    @Volatile private var running: Running? = null
    private var looking = false
    private var visible = false

    /** 还没有说过就是 null。 */
    var state: CoreState? = null
        private set
    /** 启动不了，或老是自己停：原因。 */
    @Volatile var failure: String? = null
        private set
    var trouble = Trouble.STOPPED
        private set
    /** 说过可以用了，也还没有停。 */
    var up = false
        private set
    /** 核心说的，还没有说过就是默认的。 */
    var look = Look(null, false)
        private set
    /** 升级没有成功的原因，核心接着就退出。 */
    private var refused: String? = null

    /**
     * 刚更新过，正在把数据换成新的格式：可能要一会儿，这时什么都不回答。
     * 只在主线程上改，照核心说的先后：在读的线程上先改了，排着队的旧话会又盖回来。
     */
    @Volatile var upgrade: Upgrade? = null
        private set

    fun setUp(c: Context) {
        context = c
    }

    /** `who` 需要它开着；`changed` 在状态变了、它停了时调用。 */
    fun need(who: Any, changed: () -> Unit = {}) {
        main.removeCallbacks(rest)
        needed += who
        listeners[who] = changed
        restart()
    }

    /** 没有在运行就启动。又有人来用，或用户要它重新启动：再给它机会。 */
    fun restart() {
        if (failure != null) {
            failure = null
            stops.clear()
        }
        if (running == null && needed.isNotEmpty()) start()
    }

    /** `linger`：别的都不需要了，也再开一会儿。 */
    fun release(who: Any, linger: Boolean = false) {
        listeners -= who
        if (needed.remove(who) && needed.isEmpty()) main.postDelayed(rest, if (linger) LINGER else 0)
    }

    private val rest = Runnable {
        if (needed.isEmpty()) running?.let {
            it.told = true
            // 关闭标准输入：它做完手头的就退出
            // 它可能刚好自己停了，不再收新的
            quietly { it.writer.execute { quietly { it.input.close() } } }
        }
    }

    private fun start() {
        val dir = File(context.noBackupFilesDir, "data")
        val home = Environment.getExternalStorageDirectory().path
        val program = context.applicationInfo.nativeLibraryDir + "/libwishledger.so"
        val b = ProcessBuilder(program, "--data-dir", dir.path, "--home", home, "__android")
        b.environment()["TMPDIR"] = context.cacheDir.path
        // 配对时别的设备先看到的名字。不用手机的“设备名称”：里面常有人的名字
        b.environment()["WISHLEDGER_DEVICE_NAME"] = Build.MODEL
        val r = try {
            val p = b.start()
            Running(p, p.outputStream.bufferedWriter())
        } catch (e: Exception) {
            fail("启动不了核心：${e.message}")
            return
        }
        running = r
        state = null
        write(r, now())
        // 说的最后几行，停了时当作原因
        val words = ArrayDeque<String>()
        val errors = thread {
            quietly {
                r.process.errorStream.bufferedReader().forEachLine {
                    Log.w("wishledger", it.take(500))
                    synchronized(words) {
                        words += it.take(500)
                        if (words.size > 5) words.removeFirst()
                    }
                }
            }
        }
        thread {
            runCatching { r.process.inputStream.bufferedReader().forEachLine { hear(r, it) } }
                .onFailure { Log.w("wishledger", "看不懂核心说的话", it) }
            r.ended = true
            r.writer.shutdown()
            r.process.destroy()
            r.process.waitFor()
            errors.join()
            r.asked.keys.forEach { r.asked.remove(it)?.invoke(null) }
            val why = synchronized(words) { words.joinToString("\n") }
            main.post { ended(r, why) }
        }
    }

    private fun ended(r: Running, why: String) {
        if (running !== r) return
        running = null
        state = null
        up = false
        // 升好了才停的，和升级没有关系
        val unfinished = upgrade != null && upgrade?.stage != "open"
        val told = refused
        upgrade = null
        refused = null
        Notes.closeWaiting(context)
        // 让它退出的时候又有人来了
        if (r.told) {
            if (needed.isNotEmpty()) start()
            return
        }
        val now = SystemClock.elapsedRealtime()
        stops += now
        while (stops.isNotEmpty() && now - stops.first() > WINDOW) stops.removeFirst()
        when {
            // 升级没有成功的，马上再来多半一样，每次还要重新备份；用户再打开时会再试
            unfinished -> fail(told ?: why, if (told != null) Trouble.REFUSED else Trouble.CUT)
            stops.size > RETRIES -> fail(why.ifEmpty { "核心自己停了，没有说原因" })
            needed.isNotEmpty() -> main.postDelayed({ if (running == null && needed.isNotEmpty()) start() }, 500)
        }
    }

    private fun fail(why: String, what: Trouble = Trouble.STOPPED) {
        trouble = what
        failure = why
        Alarms.later(context)
        Notes.own(context, "failed", "wishledger 停了", STOPPED, "apps")
        changed()
    }

    private fun changed() = listeners.values.toList().forEach { it() }

    /** 核心说的一行。在读它的线程上。 */
    private fun hear(r: Running, line: String) {
        val said = JSONObject(line)
        val what = said.keys().next()
        val v = said.getJSONObject(what)
        when (what) {
            "upgrading" -> main.post {
                if (running !== r) return@post
                val before = upgrade
                val l = v.getJSONObject("look")
                look = Look(if (l.isNull("dark")) null else l.getBoolean("dark"), l.getBoolean("plain"))
                val stage = v.getString("stage")
                if (stage == "failed") refused = v.getString("why")
                else upgrade = Upgrade(stage, v.getBoolean("again"), before?.since ?: SystemClock.uptimeMillis())
                // 用户这时离开的话，系统可能停掉我们：趁还许，开着服务做完
                if (before == null) KeepService.start(context)
                changed()
            }
            "ready" -> main.post {
                if (running !== r) return@post
                up = true
                upgrade = null
                changed()
            }
            "reply" -> r.asked.remove(v.getLong("id"))?.invoke(reply(v))
            "show" -> main.post { Notes.show(context, v) }
            "close" -> main.post { Notes.close(context, v.getString("key")) }
            "state" -> {
                val s = CoreState(v.getBoolean("busy"), if (v.isNull("next")) null else v.getLong("next"))
                main.post {
                    if (running !== r) return@post
                    state = s
                    Notes.close(context, "failed")
                    Alarms.set(context, s.next)
                    changed()
                    // 用户点了运行马上离开：趁系统还许，开着服务做完
                    if (s.busy && needed.isEmpty()) KeepService.start(context)
                }
            }
        }
    }

    private fun reply(v: JSONObject): Reply {
        val headers = v.optJSONArray("headers") ?: JSONArray()
        val all = (0 until headers.length()).associate {
            val h = headers.getJSONArray(it)
            h.getString(0) to h.getString(1)
        }
        return Reply(v.getInt("status"), v.optString("kind"), all, v.getString("body"), v.optBoolean("base64"))
    }

    /** 写不进去就是它停了，读它的线程会知道。 */
    private fun write(r: Running, v: JSONObject) {
        quietly {
            r.writer.execute {
                quietly {
                    r.input.write(v.toString())
                    r.input.write("\n")
                    r.input.flush()
                }
            }
        }
    }

    private fun ask(what: String, v: JSONObject, done: (Reply?) -> Unit) {
        // 正在退出的不再答，它可能还要做一会儿
        val r = running?.takeIf { !it.told } ?: return done(null)
        val id = ids.incrementAndGet()
        r.asked[id] = done
        write(r, JSONObject().put(what, v.put("id", id)))
        // 登记之前它刚好停了
        if (r.ended) r.asked.remove(id)?.invoke(null)
    }

    /** 页面的一个文件。`device`：打开着那台设备的窗口要的。`done` 收到 null 就是核心没有在运行；在别的线程上调用。 */
    fun page(path: String, device: String? = null, done: (Reply?) -> Unit) =
        ask("page", JSONObject().put("path", path).putOpt("device", device), done)

    /** 页面的一个请求。 */
    fun call(path: String, body: String, device: String? = null, done: (Reply?) -> Unit) =
        ask("call", JSONObject().put("path", path).put("body", body).putOpt("device", device), done)

    /** 那台设备现在怎样，见 [FarActivity]。 */
    fun look(device: String, done: (Reply?) -> Unit) = ask("look", JSONObject().put("device", device), done)

    private fun now() = JSONObject().put(
        "now", JSONObject().put("files", Environment.isExternalStorageManager()).put("looking", looking).put("visible", visible)
            .put("keep", Choices.keep(context))
            .put("reachable", visible || Notes.allowed(context)).put("pops", Notes.allowed(context)),
    )

    /** 改了时间或时区：以前说的下一次不算了，让它重新说。 */
    fun recheck() {
        state = null
        tellNow()
    }

    /** 用户可能刚给了或收回了权限，或换了页。`visible`：界面开着；`looking`：正看着待批准那一页。 */
    fun tellNow(visible: Boolean = this.visible, looking: Boolean = this.looking) {
        this.visible = visible
        this.looking = looking
        running?.let { write(it, now()) }
    }
}
