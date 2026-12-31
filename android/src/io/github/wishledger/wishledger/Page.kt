package io.github.wishledger.wishledger

import android.annotation.SuppressLint
import android.net.Uri
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.webkit.RenderProcessGoneDetail
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebMessage
import android.webkit.WebMessagePort
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.window.BackEvent
import org.json.JSONObject
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit

/**
 * 网页界面。地址用的主机名不存在：文件都从核心那里取，请求经消息通道，从不连网络。
 *
 * `shell`：页面要手机做的事，见 [Shell]。`choose`：让用户选一个文件给页面。`titled`：标题变了。
 */
class Page(
    private val web: WebView,
    private val shell: (String, JSONObject, (JSONObject) -> Unit) -> Unit,
    private val choose: ((Array<Uri>?) -> Unit) -> Unit,
    private val titled: (String) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    /** 拆页面发来的话：导出时一段可能很大，不耽误主线程。 */
    private val reader = HandlerThread("page").apply { start() }
    private var port: WebMessagePort? = null
    private var closed = false
    private var insets = ""
    /** 装的时候核心没有在运行。 */
    @Volatile var failed = false
        private set

    init {
        setUp()
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun setUp() {
        web.settings.apply {
            javaScriptEnabled = true
            allowFileAccess = false
            allowContentAccess = false
            blockNetworkLoads = true
            safeBrowsingEnabled = false
        }
        web.webChromeClient = object : WebChromeClient() {
            override fun onReceivedTitle(view: WebView, title: String?) = titled(title.orEmpty())
            /** 装应用文件、应用要用户当场选一个文件时，由系统列出来选；只给选中的那一个，不用权限。 */
            override fun onShowFileChooser(view: WebView, done: ValueCallback<Array<Uri>>, p: FileChooserParams): Boolean {
                choose(done::onReceiveValue)
                return true
            }
        }
        web.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView, r: WebResourceRequest) = !ours(r.url)
            override fun shouldInterceptRequest(view: WebView, r: WebResourceRequest) = file(r)
            override fun onRenderProcessGone(view: WebView, d: RenderProcessGoneDetail): Boolean {
                // 系统收回了内存，或它崩溃了：这个 WebView 不能再用
                (view.context as? MainActivity)?.recreate()
                return true
            }
        }
    }

    /** 打开一页，`null` 是首页。已经装好的由页面自己换，它才知道返回去哪里。 */
    fun open(page: String?) {
        val to = port
        if (to == null || page == null) return load(page)
        if (runCatching { to.postMessage(WebMessage(JSONObject().put("open", page).toString())) }.isFailure) load(page)
    }

    private fun load(page: String?) = web.loadUrl(if (page == null) "$ORIGIN/" else "$ORIGIN/#/$page")

    /** 核心又能用了，或知道了为什么不能用：装的时候没有装上就重新装。 */
    fun retry() {
        if (!failed) return
        failed = false
        web.reload()
    }

    private fun ours(u: Uri) = u.scheme == "https" && u.authority == HOST

    /** 在 WebView 的线程上，可以等。 */
    private fun file(r: WebResourceRequest): WebResourceResponse {
        if (!ours(r.url) || r.method != "GET") return answer(404, "text/plain", emptyMap(), byteArrayOf())
        // 页面已经在等了，由它来要；别的来源的页面到不了这里
        if (r.url.path == "/channel") {
            main.post(::connect)
            return answer(200, "text/plain", emptyMap(), byteArrayOf())
        }
        // 第三方的许可证清单在 app 里面，核心读不到
        if (r.url.path == "/licenses.txt") {
            val text = runCatching { web.context.assets.open("THIRD-PARTY-LICENSES.txt").use { it.readBytes() } }.getOrNull()
            return answer(if (text == null) 404 else 200, "text/plain", emptyMap(), text ?: byteArrayOf())
        }
        // 照片这样的内容由外壳拿着，核心没有
        if (r.url.path?.startsWith("/held/") == true) {
            val (kind, body) = Held.take(r.url.lastPathSegment.orEmpty()) ?: return answer(404, "text/plain", emptyMap(), byteArrayOf())
            return answer(200, kind, mapOf("Cache-Control" to "no-store"), body)
        }
        val got = CompletableFuture<Reply?>()
        Core.page(r.url.path ?: "/") { got.complete(it) }
        // 核心刚启动时要先打开账本
        var reply: Reply?
        do reply = runCatching { got.get(60, TimeUnit.SECONDS) }.getOrNull()
        while (reply == null && Core.upgrade != null && !got.isDone)
        if (reply != null) return answer(reply.status, reply.kind, reply.headers, reply.bytes())
        failed = true
        // 回答来晚了：它其实能用
        got.thenAccept { if (it != null) main.post(::retry) }
        // 说明写在页面上，不让启动画面挡着
        main.post { (web.context as? MainActivity)?.shown() }
        // 开头空几行，让开状态栏
        return answer(503, "text/plain", emptyMap(), ("\n\n\n\nwishledger 没有在运行。\n\n" + (Core.failure?.let { "$it\n\n回到桌面再打开，会再试一次。" } ?: "正在重新启动…")).toByteArray())
    }

    private fun answer(status: Int, kind: String, headers: Map<String, String>, body: ByteArray) = WebResourceResponse(
        kind.substringBefore(';'), "utf-8", status, if (status == 200) "OK" else "Error", headers,
        body.inputStream(),
    )

    /** 状态栏、手势条占了上下多少，用网页的像素；换了页面要再说一次。 */
    fun inset(top: Float, bottom: Float, keyboard: Boolean) {
        insets = "document.documentElement.style.setProperty('--safe-top','${top}px');" +
            "document.documentElement.style.setProperty('--safe-bottom','${bottom}px');" +
            "document.documentElement.toggleAttribute('data-keyboard',$keyboard)"
        if (port != null) web.evaluateJavascript(insets, null)
    }

    /** 告诉页面返回手势怎么样了：start、move、cancel、go。页面还没有来要通道就返回 `false`。 */
    fun back(what: String, e: BackEvent? = null): Boolean {
        val to = port ?: return false
        val said = JSONObject().put("back", what)
        if (e != null) said.put("progress", e.progress.toDouble()).put("left", e.swipeEdge == BackEvent.EDGE_LEFT)
        return runCatching { to.postMessage(WebMessage(said.toString())) }.isSuccess
    }

    /** 有别的 app 交来的文件：叫页面来拿。页面还没好的话，它一打开就会来问。 */
    fun received() {
        if (!closed) quietly { port?.postMessage(WebMessage("{\"received\":true}")) }
    }

    private fun connect() {
        if (closed) return
        web.evaluateJavascript(insets, null)
        port?.close()
        val (ours, theirs) = web.createWebMessageChannel()
        // 不留着会被回收，通道就断了
        port = ours
        ours.setWebMessageCallback(object : WebMessagePort.WebMessageCallback() {
            override fun onMessage(port: WebMessagePort, m: WebMessage) = asked(port, JSONObject(m.data))
        }, Handler(reader.looper))
        web.postWebMessage(WebMessage("wishledger", arrayOf(theirs)), Uri.parse(ORIGIN))
    }

    /** 在 `reader` 上。 */
    private fun asked(port: WebMessagePort, q: JSONObject) {
        val id = q.getLong("id")
        val path = q.getString("path")
        val body = q.getString("body")
        fun reply(status: Int, body: String) {
            val text = JSONObject().put("id", id).put("status", status).put("body", body).toString()
            // 页面可能已经关了
            main.post { quietly { port.postMessage(WebMessage(text)) } }
        }
        if (path.startsWith("/shell/")) {
            val args = JSONObject(body)
            main.post { if (!closed) shell(path.removePrefix("/shell/"), args) { reply(200, it.toString()) } }
        } else {
            Core.call(path, body) { reply(it?.status ?: 503, it?.body ?: "{}") }
        }
    }

    fun close() {
        closed = true
        port?.close()
        reader.quitSafely()
        web.destroy()
    }

    private companion object {
        const val HOST = "wishledger.invalid"
        const val ORIGIN = "https://$HOST"
    }
}
