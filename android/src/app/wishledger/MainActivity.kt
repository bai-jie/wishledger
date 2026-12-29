package app.wishledger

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

/** 唯一的界面：网页铺满，避开状态栏、挖孔和键盘。 */
class MainActivity : Activity() {
    private lateinit var web: WebView
    private lateinit var page: Page
    private val shell = Shell(this)
    private var title = ""
    private var resumed = false

    override fun onCreate(old: Bundle?) {
        super.onCreate(old)
        // 别的 app 能打开待批准那一页，再盖住说明只露出“批准”
        window.setHideOverlayWindows(true)
        web = WebView(this)
        val box = FrameLayout(this)
        box.addView(web)
        setContentView(box)
        frame(box)
        page = Page(web, shell::asked, shell::choose) {
            title = it
            look()
        }
        onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) {
            if (web.canGoBack()) web.goBack() else moveTaskToBack(true)
        }
        Core.need(this, page::retry)
        if (old == null || web.restoreState(old) == null) page.open(asked(intent))
    }

    private fun frame(box: FrameLayout) {
        val dark = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
        box.setBackgroundColor(getColor(R.color.back))
        web.setBackgroundColor(getColor(R.color.back))
        // 新的系统总是这样，旧的要说一声
        @Suppress("DEPRECATION") window.setDecorFitsSystemWindows(false)
        val light = APPEARANCE_LIGHT_STATUS_BARS or APPEARANCE_LIGHT_NAVIGATION_BARS
        window.insetsController?.setSystemBarsAppearance(if (dark) 0 else light, light)
        box.setOnApplyWindowInsetsListener { v, all ->
            val i = all.getInsets(
                WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime(),
            )
            v.setPadding(i.left, i.top, i.right, i.bottom)
            WindowInsets.CONSUMED
        }
    }

    /** 通知要打开的页。别的 app 也能启动这个界面，所以只认页面的写法；打开哪一页都不会做什么。 */
    private fun asked(i: Intent): String? =
        i.getStringExtra(PAGE)?.takeIf { Regex("[a-z]+([/?][A-Za-z0-9_.=-]{1,200})?").matches(it) }

    override fun onNewIntent(i: Intent) {
        super.onNewIntent(i)
        asked(i)?.let(page::open)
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
