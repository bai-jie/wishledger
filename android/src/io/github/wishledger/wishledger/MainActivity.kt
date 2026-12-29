package io.github.wishledger.wishledger

import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.content.res.Configuration
import android.os.Bundle
import android.view.WindowInsets
import android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
import android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
import android.webkit.WebView
import android.widget.FrameLayout
import android.window.OnBackInvokedDispatcher

/** 唯一的界面：网页铺满，状态栏和手势条由页面避开。 */
class MainActivity : Activity() {
    private lateinit var web: WebView
    private lateinit var page: Page
    private val shell = Shell(this)
    private var title = ""
    private var resumed = false
    /** 页面说的底色和深浅，可以和系统的不同；还没有说就照系统的。 */
    private var ground: Pair<Int, Boolean>? = null

    override fun onCreate(old: Bundle?) {
        super.onCreate(old)
        // 别的 app 能打开待批准那一页，再盖住说明只露出“批准”
        window.setHideOverlayWindows(true)
        web = WebView(this)
        val box = FrameLayout(this)
        box.addView(web)
        setContentView(box)
        page = Page(web, shell::asked, shell::choose) {
            title = it
            look()
        }
        frame(box)
        onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) {
            if (web.canGoBack()) web.goBack() else moveTaskToBack(true)
        }
        Core.need(this, page::retry)
        if (old == null || web.restoreState(old) == null) page.open(asked(intent))
        // 重建界面时已经收过了
        if (old == null) receive(intent)
    }

    /** 别的 app 交来一个文件：读出来，叫页面来拿。 */
    private fun receive(i: Intent) {
        Received.of(this, i)?.let { Received.read(this, it, page::received) }
    }

    /** 换深浅色、转屏时不重建界面，没填完的才留得住。 */
    override fun onConfigurationChanged(now: Configuration) {
        super.onConfigurationChanged(now)
        colours()
    }

    /** 换了外观。 */
    fun bars(back: Int, dark: Boolean) {
        ground = Pair(back, dark)
        colours()
    }

    private fun colours() {
        val night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        val (back, dark) = ground ?: Pair(getColor(R.color.back), night)
        (web.parent as FrameLayout).setBackgroundColor(back)
        web.setBackgroundColor(back)
        val light = APPEARANCE_LIGHT_STATUS_BARS or APPEARANCE_LIGHT_NAVIGATION_BARS
        window.insetsController?.setSystemBarsAppearance(if (dark) 0 else light, light)
    }

    private fun frame(box: FrameLayout) {
        colours()
        // 新的系统总是这样，旧的要说一声
        @Suppress("DEPRECATION") window.setDecorFitsSystemWindows(false)
        box.setOnApplyWindowInsetsListener { v, all ->
            val i = all.getInsets(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime(),
            )
            val density = resources.displayMetrics.density
            if (resources.configuration.screenWidthDp > 760) {
                // 宽屏的样子没有给状态栏留地方
                v.setPadding(i.left, i.top, i.right, i.bottom)
                page.inset(0f, 0f, false)
            } else {
                // 页面铺到状态栏和手势条下面，由它自己避开；键盘弹出时缩到键盘上面
                val keyboard = all.isVisible(WindowInsets.Type.ime())
                v.setPadding(i.left, 0, i.right, if (keyboard) i.bottom else 0)
                page.inset(i.top / density, if (keyboard) 0f else i.bottom / density, keyboard)
            }
            WindowInsets.CONSUMED
        }
    }

    /** 通知要打开的页。别的 app 也能启动这个界面，所以只认页面的写法；打开哪一页都不会做什么。 */
    private fun asked(i: Intent): String? =
        i.getStringExtra(PAGE)?.takeIf { Regex("[a-z]+([/?][A-Za-z0-9_.=-]{1,200})?").matches(it) }

    override fun onNewIntent(i: Intent) {
        super.onNewIntent(i)
        asked(i)?.let(page::open)
        receive(i)
    }

    override fun onSaveInstanceState(b: Bundle) {
        super.onSaveInstanceState(b)
        web.saveState(b)
    }

    override fun onStart() {
        super.onStart()
        Core.need(this, page::retry)
        // 更新 app 或系统停掉它以后，趁在前台重新开着
        if (Choices.keep(this)) KeepService.start(this)
    }

    /** 从系统设置回来也经过这里。 */
    override fun onResume() {
        super.onResume()
        web.onResume()
        resumed = true
        look()
    }

    override fun onPause() {
        resumed = false
        look()
        web.onPause()
        super.onPause()
    }

    /** 正看着待批准那一页时不用再弹通知，和桌面版一样看标题。 */
    private fun look() = Core.tellNow(resumed, resumed && title.endsWith("待批准"))

    override fun onStop() {
        // 手头的做完再停；刚离开时系统还许启动前台服务
        if (Core.state?.busy == true) KeepService.start(this)
        Core.release(this, linger = true)
        super.onStop()
    }

    override fun onDestroy() {
        Core.release(this)
        page.close()
        shell.close()
        super.onDestroy()
    }

    @Deprecated("没有 androidx 就用它")
    override fun onActivityResult(code: Int, result: Int, data: Intent?) {
        val file = data?.data?.takeIf { result == RESULT_OK }
        when (code) {
            Shell.SAVE -> shell.picked(file)
            Shell.OPEN -> shell.opened(file)
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<out String>, results: IntArray) =
        shell.answered(code, results.firstOrNull() == PERMISSION_GRANTED)

    companion object {
        const val PAGE = "page"
    }
}
