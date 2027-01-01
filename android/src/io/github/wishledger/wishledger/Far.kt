package io.github.wishledger.wishledger

import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Color
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.text.BidiFormatter
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowInsets
import android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
import android.webkit.CookieManager
import android.webkit.GeolocationPermissions
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.ServiceWorkerClient
import android.webkit.ServiceWorkerController
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebMessage
import android.webkit.WebMessagePort
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import org.json.JSONObject
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit

/**
 * 打开着另一台设备的窗口（docs/design/devices.md 的“打开另一台的页面”）：最上面一条由我们画，下面是那台设备自己的页面。
 *
 * **那个页面当作不可信的**。它在自己的 WebView 里，和这一台自己的页面不同来源、不在一段历史里：
 * 换不掉、关不掉这个窗口，也退不到这一台自己的页面上。返回和关掉只由这里决定。
 */
class FarActivity : Activity() {
    private lateinit var device: String
    private lateinit var title: TextView
    private lateinit var how: TextView
    private lateinit var more: TextView
    private lateinit var place: FrameLayout
    /** 盖住整个页面的说明：还没连上、不让看、页面停了。 */
    private lateinit var cover: LinearLayout
    private lateinit var said: TextView
    private lateinit var reopen: Button
    private var page: FarPage? = null
    /** 打开以后先到哪一张待批准的卡。 */
    private var ask: String? = null
    /** 它的页面自己停了，要用户点了才再打开。 */
    private var broken = false
    private var quick = 0
    private val main = Handler(Looper.getMainLooper())
    private val next = Runnable { look() }
    private var back: OnBackInvokedCallback? = null

    override fun onCreate(old: Bundle?) {
        super.onCreate(old)
        // 和自己的界面一样，不让别的 app 盖住，骗用户点批准
        window.setHideOverlayWindows(true)
        val asked = intent.getStringExtra(DEVICE)?.takeIf(KEY::matches)
        if (asked == null) return finish()
        device = asked
        ask = intent.getStringExtra(ASK)?.takeIf(NUMBER::matches)
        draw()
        Core.need(this, ::again)
    }

    private fun dp(n: Int) = (n * resources.displayMetrics.density).toInt()

    private fun text(size: Float, color: Int) = TextView(this).apply {
        textSize = size
        setTextColor(color)
    }

    private fun draw() {
        title = text(16f, Color.WHITE).apply { maxLines = 1; ellipsize = TextUtils.TruncateAt.END }
        how = text(13f, SOFT).apply { accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        more = text(13f, SOFT).apply { visibility = View.GONE; setPadding(dp(16), 0, dp(16), dp(12)) }
        val words = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(title)
            addView(how)
        }
        val close = Button(this, null, android.R.attr.borderlessButtonStyle).apply {
            text = "关掉"
            setTextColor(Color.WHITE)
            minimumHeight = dp(48)
            setOnClickListener { finish() }
        }
        val line = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(4), dp(4), dp(4))
            addView(words, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
            addView(close)
        }
        said = text(16f, Color.BLACK).apply { gravity = Gravity.CENTER }
        reopen = Button(this).apply {
            text = "重新打开"
            setOnClickListener {
                broken = false
                look()
            }
        }
        cover = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setPadding(dp(32), 0, dp(32), 0)
            isClickable = true
            addView(said)
            addView(reopen, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT).apply { topMargin = dp(16) })
        }
        place = FrameLayout(this).apply { addView(cover) }
        val all = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(BAR)
            addView(line)
            addView(more)
            addView(place, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        }
        setContentView(all)
        @Suppress("DEPRECATION") window.setDecorFitsSystemWindows(false)
        all.setOnApplyWindowInsetsListener { v, s ->
            val i = s.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
            v.setPadding(i.left, i.top, i.right, 0)
            // 页面不用避开手势条和键盘：那里归我们画
            place.setPadding(0, 0, 0, i.bottom)
            WindowInsets.CONSUMED
        }
        colours()
        cover("正在连接…")
    }

    override fun onConfigurationChanged(now: Configuration) {
        super.onConfigurationChanged(now)
        colours()
    }

    /** 上面一条总是深色；下面跟着系统。 */
    private fun colours() {
        val night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        val ground = getColor(R.color.back)
        place.setBackgroundColor(ground)
        cover.setBackgroundColor(ground)
        page?.web?.setBackgroundColor(ground)
        said.setTextColor(if (night) Color.WHITE else Color.BLACK)
        window.insetsController?.setSystemBarsAppearance(if (night) 0 else APPEARANCE_LIGHT_NAVIGATION_BARS, APPEARANCE_LIGHT_NAVIGATION_BARS)
    }

    private fun cover(why: String, button: Boolean = false) {
        said.text = why
        reopen.visibility = if (button) View.VISIBLE else View.GONE
        cover.visibility = View.VISIBLE
    }

    /** 马上再问一次。 */
    private fun again() {
        main.removeCallbacks(next)
        main.post(next)
    }

    /** 它现在怎样。断着的话，核心每问一次就试着连一次。 */
    private fun look() {
        main.removeCallbacks(next)
        Core.look(device) { r ->
            main.post {
                if (isDestroyed) return@post
                val wait = runCatching { show(r?.let { JSONObject(it.body) }) }.getOrDefault(SOON)
                main.removeCallbacks(next)
                if (looking) main.postDelayed(next, wait)
            }
        }
    }

    /** 写上现在怎样，返回过多久再问。 */
    private fun show(answer: JSONObject?): Long {
        val d = answer?.optJSONObject("ok")
        if (d == null) {
            val error = answer?.optJSONObject("error")
            how("${if (page == null) "" else "现在点什么都不会做。"}${Core.failure ?: "wishledger 没有在运行，正在启动…"}".takeIf { error == null }.orEmpty(), true)
            if (error != null) {
                // 在这一台上移除了：看过的内容不留在屏幕上
                leave()
                cover(error.getString("message"))
            }
            return SOON
        }
        val name = "“${BidiFormatter.getInstance().unicodeWrap(d.getString("name"))}”"
        val state = d.getJSONObject("state")
        val why = state.optString("why")
        val seen = "最后一次在线：${time(d.getLong("seen"))}。看看它是不是开着、连着网、运行着 wishledger；睡着了也连不上。会一直再试。"
        var lost = ""
        val wait = when (state.getString("is")) {
            "up" -> {
                how(route(state), false)
                if (page == null && !broken) open()
                SOON
            }
            "down" -> {
                how("连不上，正在再试", true)
                if (page == null) cover("连不上$name\n\n$why\n\n$seen")
                else lost = "下面还是断开以前的样子，现在点什么都不会做。原因：$why。\n$seen"
                SOON
            }
            "refused" -> {
                leave()
                how("它不让这一台操作", true)
                cover("$name 不让这一台操作\n\n$why")
                SELDOM
            }
            else -> {
                how("正在连接…", false)
                if (page == null && !broken) cover("正在连接$name…")
                // 刚开始连的时候多问几次，连上了马上就看得到
                if (quick < 40) 50L * ++quick else SOON
            }
        }
        title.text = (if (page == null) "打开" else "正在操作") + name
        setTitle(title.text)
        more.text = lost
        more.visibility = if (lost.isEmpty()) View.GONE else View.VISIBLE
        return wait
    }

    /** 一样的不重写，免得读屏一直念。 */
    private fun how(say: String, lost: Boolean) {
        if (how.text.toString() != say) how.text = say
        how.setTextColor(if (lost) LOST else SOFT)
    }

    /** 怎么连着的，写法和 there.js 的一样。 */
    private fun route(s: JSONObject): String {
        val way = if (s.isNull("relayed")) "已连上" else if (s.getBoolean("relayed")) "经中转" else "直连"
        val ms = if (s.isNull("round_trip")) 0 else s.getLong("round_trip")
        val near = if (ms < 100) 10 else 50
        return if (ms < 5) way else "$way，来回 ${(ms + near / 2) / near * near} 毫秒"
    }

    /** 写法和 words.js 的 `time` 一样，不跟手机的语言走。 */
    private fun time(ms: Long): String {
        val t = Instant.ofEpochMilli(ms).atZone(ZoneId.systemDefault())
        val today = LocalDate.now()
        val day = when (t.toLocalDate()) {
            today -> "今天"
            today.minusDays(1) -> "昨天"
            else -> (if (t.year == today.year) "" else "${t.year}年") + "${t.monthValue}月${t.dayOfMonth}日"
        }
        return "$day ${DateTimeFormatter.ofPattern("HH:mm").format(t)}"
    }

    private fun open() {
        val p = FarPage(this, device, ::moved, ::gone)
        page = p
        place.addView(p.web, 0)
        p.web.setBackgroundColor(getColor(R.color.back))
        cover.visibility = View.GONE
        // 只去一次：页面停了、重新打开时从首页开始
        p.start(ask)
        ask = null
        p.web.requestFocus()
    }

    /** 收掉它的页面。 */
    private fun leave() {
        page?.let {
            place.removeView(it.web)
            it.close()
        }
        page = null
        moved()
    }

    /** 它的页面停了：说一声，留在这里。不自己关掉窗口，免得正好点中下面自己的界面。 */
    private fun gone() {
        broken = true
        leave()
        cover("那台设备的页面自己停了。", button = true)
    }

    /** 它自己还有上一页就回上一页，没有就关掉这个窗口（由系统做，看得到下面是什么）。 */
    private fun moved() {
        val on = page?.web?.canGoBack() == true
        if (on == (back != null)) return
        back?.let(onBackInvokedDispatcher::unregisterOnBackInvokedCallback)
        back = if (on) OnBackInvokedCallback { page?.web?.goBack() } else null
        back?.let { onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, it) }
    }

    private var looking = false

    override fun onStart() {
        super.onStart()
        if (!isFinishing) Core.need(this, ::again)
    }

    override fun onResume() {
        super.onResume()
        page?.web?.onResume()
        looking = true
        // 界面开着核心才连别的设备
        Core.tellNow(visible = true, looking = false)
        if (!isFinishing) again()
    }

    override fun onPause() {
        looking = false
        main.removeCallbacks(next)
        Core.tellNow(visible = false, looking = false)
        page?.web?.onPause()
        super.onPause()
    }

    override fun onStop() {
        Core.release(this, linger = true)
        super.onStop()
    }

    override fun onDestroy() {
        main.removeCallbacks(next)
        Core.release(this)
        page?.close()
        super.onDestroy()
    }

    companion object {
        private const val DEVICE = "device"
        private const val ASK = "ask"
        private val NUMBER = Regex("[0-9]{1,15}")
        private val KEY = Regex("[0-9a-f]{64}")
        private const val SOON = 2_000L
        private const val SELDOM = 10_000L
        /** 和 there.css 的一样。 */
        private val BAR = Color.rgb(0x12, 0x14, 0x16)
        private val SOFT = Color.rgb(0xc4, 0xc8, 0xcc)
        private val LOST = Color.rgb(0xff, 0xc8, 0x57)

        /** 打开那台设备；公钥写得不对就什么也不做。`ask`：直接到那里等着批准的这一个，不是编号就只打开。 */
        fun open(from: Context, device: String, ask: String) {
            if (KEY.matches(device)) from.startActivity(Intent(from, FarActivity::class.java).putExtra(DEVICE, device).putExtra(ASK, ask).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP))
        }
    }
}

/**
 * 一台设备的页面，不可信。
 *
 * - 来源是它自己的：主机名以它的公钥开头，和这一台自己的、别的设备的都不同。
 * - 要的每个文件都经 [file]，只认这个主机名，只给那台设备的；去别处的都由 [WebViewClient] 拦下。
 * - 命令走消息通道（[asked]）。通道只给这个 WebView，是哪一台按它定，不看页面写的；只转 `/api/` 下面的，
 *   **没有外壳的接口**（[Shell]）：选文件、拍照、分享、通知、触感都没有。
 */
class FarPage(
    private val at: Activity,
    private val device: String,
    private val moved: () -> Unit,
    private val gone: () -> Unit,
) {
    val web = WebView(at)
    private val host = "${device.take(40)}.wishledger.invalid"
    private val origin = "https://$host"
    private val main = Handler(Looper.getMainLooper())
    private val reader = HandlerThread("far").apply { start() }
    private var port: WebMessagePort? = null
    private var closed = false

    init {
        shut()
        setUp()
    }

    /** 整个 app 都不用的两样：Cookie（主机名后半一样，会互相看到），后台脚本（它要的文件不经过 [file]）。 */
    private fun shut() {
        CookieManager.getInstance().setAcceptCookie(false)
        ServiceWorkerController.getInstance().apply {
            serviceWorkerWebSettings.blockNetworkLoads = true
            setServiceWorkerClient(object : ServiceWorkerClient() {
                override fun shouldInterceptRequest(r: WebResourceRequest) = no()
            })
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun setUp() {
        web.settings.apply {
            javaScriptEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = true
            safeBrowsingEnabled = false
            setGeolocationEnabled(false)
            setSupportMultipleWindows(false)
            javaScriptCanOpenWindowsAutomatically = false
        }
        web.webChromeClient = object : WebChromeClient() {
            // 不接的话，系统会替它弹出来
            override fun onJsAlert(v: WebView, u: String?, m: String?, r: JsResult) = refuse(r)
            override fun onJsConfirm(v: WebView, u: String?, m: String?, r: JsResult) = refuse(r)
            override fun onJsPrompt(v: WebView, u: String?, m: String?, d: String?, r: JsPromptResult) = refuse(r)
            /** 不拦它离开。 */
            override fun onJsBeforeUnload(v: WebView, u: String?, m: String?, r: JsResult): Boolean {
                r.confirm()
                return true
            }
            override fun onPermissionRequest(r: PermissionRequest) = r.deny()
            override fun onGeolocationPermissionsShowPrompt(o: String?, done: GeolocationPermissions.Callback) = done.invoke(o, false, false)
            override fun onShowFileChooser(v: WebView, done: ValueCallback<Array<Uri>>, p: FileChooserParams): Boolean {
                done.onReceiveValue(null)
                Toast.makeText(at, "从手机上操作别的设备时，还不能选文件", Toast.LENGTH_LONG).show()
                return true
            }
        }
        web.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest) = !ours(r.url)
            override fun shouldInterceptRequest(v: WebView, r: WebResourceRequest) = file(r)
            override fun doUpdateVisitedHistory(v: WebView, u: String?, again: Boolean) = moved()
            override fun onRenderProcessGone(v: WebView, d: RenderProcessGoneDetail): Boolean {
                if (!closed) gone()
                return true
            }
        }
    }

    private fun refuse(r: JsResult): Boolean {
        r.cancel()
        return true
    }

    fun start(ask: String?) = web.loadUrl(if (ask == null) "$origin/" else "$origin/#/approvals/$ask")

    private fun ours(u: Uri) = u.scheme == "https" && u.authority == host

    /** 在 WebView 的线程上，可以等。总要给一个回答：返回 `null` 就会真的去连网络。 */
    private fun file(r: WebResourceRequest): WebResourceResponse {
        if (!ours(r.url) || r.method != "GET") return no()
        if (r.url.path == "/channel") {
            main.post(::connect)
            return answer(200, "text/plain", emptyMap(), byteArrayOf())
        }
        val got = CompletableFuture<Reply?>()
        Core.page(r.url.path ?: "/", device) { got.complete(it) }
        val reply = runCatching { got.get(60, TimeUnit.SECONDS) }.getOrNull() ?: return no()
        return answer(reply.status, reply.kind, reply.headers, reply.bytes())
    }

    private fun no() = answer(404, "text/plain", emptyMap(), byteArrayOf())

    private fun answer(status: Int, kind: String, headers: Map<String, String>, body: ByteArray) =
        WebResourceResponse(kind.substringBefore(';'), "utf-8", status, if (status == 200) "OK" else "Error", headers, body.inputStream())

    /** 要通道的办法和 [Page] 的一样，定了不能改：那台设备的版本可能不同。 */
    private fun connect() {
        if (closed) return
        port?.close()
        val (ours, theirs) = web.createWebMessageChannel()
        port = ours
        ours.setWebMessageCallback(object : WebMessagePort.WebMessageCallback() {
            override fun onMessage(port: WebMessagePort, m: WebMessage) = quietly { asked(port, JSONObject(m.data)) }
        }, Handler(reader.looper))
        web.postWebMessage(WebMessage("wishledger", arrayOf(theirs)), Uri.parse(origin))
    }

    /** 在 `reader` 上。它写什么都可能：看不懂的不理。 */
    private fun asked(port: WebMessagePort, q: JSONObject) {
        val id = q.getLong("id")
        fun reply(status: Int, body: String) {
            val text = JSONObject().put("id", id).put("status", status).put("body", body).toString()
            main.post { if (!closed) quietly { port.postMessage(WebMessage(text)) } }
        }
        val path = q.getString("path")
        if (!path.startsWith("/api/")) return reply(404, "{}")
        Core.call(path, q.getString("body"), device) { reply(it?.status ?: 503, it?.body ?: "{}") }
    }

    fun close() {
        closed = true
        port?.close()
        reader.quitSafely()
        web.destroy()
        // 它存在手机上的也不留
        WebStorage.getInstance().deleteOrigin(origin)
    }
}
