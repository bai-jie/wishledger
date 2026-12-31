package io.github.wishledger.wishledger

import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager.PERMISSION_GRANTED
import android.content.res.Configuration
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.Gravity
import android.view.MotionEvent
import android.view.WindowInsets
import android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
import android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
import android.webkit.WebView
import android.widget.FrameLayout
import android.widget.TextView
import android.window.BackEvent
import android.window.OnBackAnimationCallback
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import android.window.SplashScreenView

/** 唯一的界面：网页铺满，状态栏和手势条由页面避开。 */
class MainActivity : Activity() {
    private lateinit var web: WebView
    private lateinit var page: Page
    private val shell = Shell(this)
    private var title = ""
    private var resumed = false
    /** 页面说的底色和深浅，可以和系统的不同；还没有说就照系统的。 */
    private var ground: Pair<Int, Boolean>? = null
    /** 第一屏画好了，启动画面可以收起来。 */
    private var drawn = false
    private var splash: SplashScreenView? = null
    /** 升级数据时盖在网页上的说明。 */
    private var wait: TextView? = null
    /** 升级完了，等着页面的第一屏。 */
    private var leaving = false
    private val expire = Runnable { uncover() }
    private var calm = 0L
    private var early = false
    /** 装着时返回由页面来做；没装时系统自己回到桌面，也有它的预览。 */
    private var back: OnBackInvokedCallback? = null

    override fun onCreate(old: Bundle?) {
        super.onCreate(old)
        // 别的 app 能打开待批准那一页，再盖住说明只露出“批准”
        window.setHideOverlayWindows(true)
        web = WebView(this)
        val box = FrameLayout(this)
        box.addView(web)
        setContentView(box)
        ground = Choices.ground(this, night())
        // 启动画面留在最上面，网页在它下面画好了再淡出，中间没有空白
        splashScreen.setOnExitAnimationListener {
            splash = it
            if (drawn) ready()
        }
        // 核心起不来、页面没有说话时也不能一直停在启动画面
        box.postDelayed(::ready, 12_000)
        page = Page(web, shell::asked, shell::choose) {
            title = it
            look()
        }
        frame(box)
        Core.need(this, ::changed)
        upgrading()
        if (old == null) Photos.clean(this, all = true) else shell.restore(old)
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

    /** 页面的第一屏好了；等它真的画出来再收起启动画面，不闪一下底色。 */
    fun shown() {
        web.postVisualStateCallback(0, object : WebView.VisualStateCallback() {
            override fun onComplete(id: Long) {
                // 还在升级的话，下面只是一页“没有在运行”
                if (!Core.upgrading) uncover()
                ready()
            }
        })
    }

    /** 核心的情况变了。 */
    private fun changed() {
        page.retry()
        upgrading()
    }

    /** 这时页面要什么都没有回答，由我们说明。不升级了，等页面的第一屏好了再收起，它一直不好也会收起。 */
    private fun upgrading() {
        if (!Core.upgrading) {
            if (wait != null && !leaving) web.postDelayed(expire, COVERED)
            leaving = wait != null
            return
        }
        web.removeCallbacks(expire)
        leaving = false
        if (wait != null) return
        val (back, dark) = ground ?: Pair(getColor(R.color.back), night())
        wait = TextView(this).apply {
            text = "正在升级数据…\n\n可能要一会儿，请不要关掉。换之前会先备份，中途停了也不会坏。"
            textSize = 17f
            gravity = Gravity.CENTER
            setPadding(96, 0, 96, 0)
            setTextColor(if (dark) Color.WHITE else Color.BLACK)
            setBackgroundColor(back)
            // 不让点到下面的网页
            isClickable = true
        }
        (web.parent as FrameLayout).addView(wait)
        ready()
    }

    private fun uncover() {
        web.removeCallbacks(expire)
        leaving = false
        wait?.let((web.parent as FrameLayout)::removeView)
        wait = null
    }

    private fun ready() {
        drawn = true
        val s = splash ?: return
        splash = null
        calm = SystemClock.uptimeMillis() + 400
        s.animate().alpha(0f).setDuration(180).withEndAction(s::remove)
    }

    /** 按在启动画面上、它刚收起来时按下的都不算，整个手势一起丢掉：不然会点中下面刚露出来的东西。 */
    override fun dispatchTouchEvent(e: MotionEvent): Boolean {
        if (e.actionMasked == MotionEvent.ACTION_DOWN) early = !drawn || e.eventTime < calm
        return early || super.dispatchTouchEvent(e)
    }

    /** 页面说的：返回由它来做（还有上一页，或开着弹出的），还是回到桌面。 */
    fun backs(on: Boolean) {
        if (on == (back != null)) return
        val d = onBackInvokedDispatcher
        back?.let(d::unregisterOnBackInvokedCallback)
        back = if (!on) null
        else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) Following(page, ::goBack)
        else OnBackInvokedCallback(::goBack)
        back?.let { d.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, it) }
    }

    private fun goBack() {
        // 返回去哪里只有页面知道；它还没好就回到桌面
        if (!page.back("go")) moveTaskToBack(true)
    }

    /** 换了外观。 */
    fun bars(back: Int, dark: Boolean) {
        ground = Pair(back, dark)
        Choices.setGround(this, back, dark, night())
        colours()
    }

    private fun night() =
        resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES

    private fun colours() {
        val (back, dark) = ground ?: Pair(getColor(R.color.back), night())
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
        shell.save(b)
    }

    override fun onStart() {
        super.onStart()
        Core.need(this, ::changed)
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
            Shell.PHOTO -> shell.shot(result == RESULT_OK, file)
        }
    }

    override fun onRequestPermissionsResult(code: Int, names: Array<out String>, results: IntArray) =
        shell.answered(code, results.firstOrNull() == PERMISSION_GRANTED)

    companion object {
        const val PAGE = "page"
        /** 升级完了，最多再等页面的第一屏多久。 */
        private const val COVERED = 5_000L
    }
}

/** 返回手势跟着手指走，告诉页面到哪里了；Android 14 起才有。 */
private class Following(private val page: Page, private val go: () -> Unit) : OnBackAnimationCallback {
    override fun onBackStarted(e: BackEvent) {
        page.back("start", e)
    }
    override fun onBackProgressed(e: BackEvent) {
        page.back("move", e)
    }
    override fun onBackCancelled() {
        page.back("cancel")
    }
    override fun onBackInvoked() = go()
}
