package io.github.wishledger.wishledger

import android.animation.ValueAnimator
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.res.ColorStateList
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Outline
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.LayerDrawable
import android.graphics.drawable.RippleDrawable
import android.os.SystemClock
import android.transition.TransitionManager
import android.view.Gravity
import android.view.View
import android.view.View.MeasureSpec
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.ViewOutlineProvider
import android.view.ViewTreeObserver
import android.view.WindowInsets
import android.view.animation.PathInterpolator
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.window.SplashScreenView

/** 盖着的那一页要说的。 */
sealed interface Telling {
    /** 正在升级数据。`again`：上次没有做完。 */
    data class Working(val stage: String, val again: Boolean) : Telling
    /** 用户点了再试，还不知道怎样。 */
    data object Opening : Telling
    data class Failed(val title: String, val body: String, val why: String) : Telling
}

/** 底色、深浅，和有没有光、动不动。 */
data class Tone(val back: Int, val dark: Boolean, val plain: Boolean)

/**
 * 网页还用不了时盖在它上面的一页：正在升级数据，或核心起不来的原因。只有它决定什么时候盖上、收起
 * （[update]），都看 [Core] 和页面现在怎样，不靠谁记得来收。都在主线程上用。
 */
class Cover(
    private val at: Activity,
    private val web: View,
    private val tone: () -> Tone,
    /** 页面装的时候核心没有在运行。 */
    private val pageFailed: () -> Boolean,
    /** 盖上了，启动画面可以交给它；`null` 是已经收起了。 */
    private val changed: (CoverView?) -> Unit,
) {
    private var view: CoverView? = null
    private var since = 0L
    /** 用户点了再试的时候。 */
    private var retried: Long? = null
    /** 核心可以用了、在等页面的第一屏的时候。 */
    private var waiting: Long? = null
    private val again = Runnable(::update)
    val shown get() = view != null

    /** 核心、页面怎样有了变化，或到了该看一眼的时候。`page`：页面自己的第一屏画好了。 */
    fun update(page: Boolean = false) {
        web.removeCallbacks(again)
        val now = SystemClock.uptimeMillis()
        val said = Core.upgrade
        val failed = Core.failure
        if (failed != null || said != null || !Core.up) waiting = null
        else if (waiting == null) waiting = now
        if (failed == null && page) retried = null
        val pressed = retried
        when {
            // 马上又没有成，也让人看得到试过了
            pressed != null && now - pressed < TRIED -> later(TRIED - (now - pressed), Telling.Opening)
            failed != null -> {
                retried = null
                // 用着的时候停了的，页面上自己会说
                if (pageFailed() || Core.trouble != Trouble.STOPPED || view != null) show(telling(failed)) else hide(now)
            }
            said != null -> {
                val telling = Telling.Working(said.stage, said.again)
                // 很快就好的不盖，免得一闪
                val left = said.since + SLOW - now
                if (view == null && left > 0) later(left, null) else show(telling)
            }
            view == null -> {}
            page -> hide(now)
            // 不靠页面：它一直不来也收起
            else -> waiting?.let { if (now - it >= PAGE) hide(now) else later(PAGE - (now - it), null) }
        }
    }

    private fun later(after: Long, telling: Telling?) {
        telling?.let(::show)
        web.postDelayed(again, after)
    }

    private fun telling(why: String): Telling = when (Core.trouble) {
        Trouble.REFUSED -> Telling.Failed(
            "数据升级没有成功",
            "数据没有动，还是升级前的样子。可以再试一次。请不要卸载 wishledger：卸载会删掉数据。还是不行，就等下一个版本，直接装在上面。", why,
        )
        Trouble.CUT -> Telling.Failed("升级数据时中途停了", "数据没有坏：没有做完的不算，再试一次会从头再来。", why)
        Trouble.STOPPED -> Telling.Failed(
            "wishledger 没有在运行", "应用现在不能定时运行。已经做过的都在账本里，不会丢。可以再试一次。", why,
        )
    }

    private fun show(t: Telling) {
        // 正要收起的不接着用
        val v = view ?: CoverView(at, tone(), ::retry).also {
            view = it
            since = SystemClock.uptimeMillis()
            at.addContentView(it, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
            it.requestApplyInsets()
            // 下面的网页还是空的，读屏时不要读到
            web.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
            it.say(t)
            changed(it)
        }
        v.say(t)
    }

    /** 至少留够看清的时间，最多让页面多等一秒。 */
    private fun hide(now: Long) {
        val v = view ?: return
        if (now - since < SEEN) {
            web.postDelayed({ if (view === v) update(page = true) }, SEEN - (now - since))
            return
        }
        view = null
        web.importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_AUTO
        changed(null)
        v.leave()
    }

    /** 系统换了深浅：照新的再画一次。 */
    fun repaint() {
        val old = view ?: return
        val v = CoverView(at, tone(), ::retry)
        old.said?.let(v::say)
        at.addContentView(v, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT))
        v.requestApplyInsets()
        view = v
        changed(v)
        old.drop()
    }

    private fun retry() {
        retried = SystemClock.uptimeMillis()
        Core.restart()
        update()
    }

    private companion object {
        /** 升级多久还没好才盖上。 */
        const val SLOW = 500L
        const val SEEN = 1_000L
        const val TRIED = 700L
        /** 核心能用以后，最多再等页面的第一屏多久，和启动画面一样。 */
        const val PAGE = 12_000L
    }
}

/** 光、玻璃一样的卡片，和里面的字。颜色照 `app.css`，光的大小和位置照 `effects.css`。 */
class CoverView(at: Context, val tone: Tone, private val retry: () -> Unit) : FrameLayout(at) {
    private val still = tone.plain || !ValueAnimator.areAnimatorsEnabled()
    private val ink = if (tone.dark) 0xfff1f2f4.toInt() else 0xff131416.toInt()
    private val muted = if (tone.dark) 0xffb5b9bf.toInt() else 0xff4c5056.toInt()
    private val icon = View(at)
    private val title = text(22f, ink, bold = true)
    private val body = text(15f, muted)
    private val steps = LinearLayout(at)
    private val long = text(13f, muted)
    private val reason = text(13f, ink)
    private val words = LinearLayout(at)
    private val scroll = ScrollView(at)
    private val buttons = LinearLayout(at)
    private val card = Glass(at, tone)
    private val slow = Runnable {
        if (!still) TransitionManager.beginDelayedTransition(this)
        long.visibility = VISIBLE
    }
    private val light = listOf(Paint(), Paint(), Paint())
    var said: Telling? = null
        private set

    init {
        setBackgroundColor(tone.back)
        setWillNotDraw(false)
        // 卡片的影子画在它外面
        clipChildren = false
        clipToPadding = false
        // 不让点到下面的网页
        isClickable = true
        accessibilityPaneTitle = "wishledger"
        title.isAccessibilityHeading = true
        // 和网页里的一样是圆角方形，不是各家桌面的圆形、水滴形：四周多出来的四分之一自己裁掉
        icon.background = LayerDrawable(arrayOf(at.getDrawable(R.drawable.icon_back), at.getDrawable(R.drawable.icon_front))).apply {
            for (i in 0..1) setLayerInset(i, -dp(16), -dp(16), -dp(16), -dp(16))
        }
        icon.clipToOutline = true
        icon.outlineProvider = object : ViewOutlineProvider() {
            override fun getOutline(v: View, o: Outline) = o.setRoundRect(0, 0, v.width, v.height, v.width * 0.225f)
        }
        icon.importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        words.orientation = LinearLayout.VERTICAL
        words.addView(icon, LinearLayout.LayoutParams(dp(64), dp(64)).apply { bottomMargin = dp(24) })
        words.addView(title)
        words.addView(body, below(8))
        steps.orientation = LinearLayout.VERTICAL
        steps.accessibilityLiveRegion = ACCESSIBILITY_LIVE_REGION_POLITE
        words.addView(steps, below(20))
        long.accessibilityLiveRegion = ACCESSIBILITY_LIVE_REGION_POLITE
        long.text = "历史记录多，可能要几分钟，可以先去做别的。"
        words.addView(long, below(20))
        reason.setTextIsSelectable(true)
        reason.setPadding(dp(16), dp(12), dp(16), dp(12))
        reason.background = round(fade(ink, 0.05f), 14f)
        words.addView(reason, below(20))
        scroll.addView(words)
        scroll.isVerticalFadingEdgeEnabled = true
        card.orientation = LinearLayout.VERTICAL
        card.setPadding(dp(28), dp(28), dp(28), dp(28))
        card.addView(scroll, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT, 1f))
        buttons.orientation = LinearLayout.VERTICAL
        buttons.addView(button("再试一次", ink, tone.back) { retry() }, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        buttons.addView(button("复制原因", fade(ink, 0.07f), ink, ::copy), below(8))
        card.addView(buttons, below(20))
        addView(card, LayoutParams(MATCH_PARENT, WRAP_CONTENT, Gravity.CENTER))
    }

    /** 说到哪一步，或为什么不行。同一种的只改变了的字。 */
    fun say(t: Telling) {
        val before = said
        if (t == before) return
        said = t
        val failed = t as? Telling.Failed
        val working = t as? Telling.Working
        title.text = when (t) {
            is Telling.Working -> "正在升级数据"
            Telling.Opening -> "正在打开"
            is Telling.Failed -> t.title
        }
        body.text = when (t) {
            is Telling.Working ->
                if (t.again) "上次没有做完，这次从头再来，数据没有坏。" else "更新后要换成新的数据格式，会先备份。"
            Telling.Opening -> "请等一下。"
            is Telling.Failed -> t.body
        }
        steps.visibility = if (failed == null) VISIBLE else GONE
        steps.removeAllViews()
        if (working != null) stages(working.stage) else if (failed == null) steps.addView(row("启动 wishledger", 0))
        reason.text = failed?.why
        reason.visibility = if (failed?.why.isNullOrEmpty()) GONE else VISIBLE
        buttons.visibility = if (failed == null) GONE else VISIBLE
        buttons.getChildAt(1).visibility = reason.visibility
        if (before == null || before::class != t::class) {
            removeCallbacks(slow)
            long.visibility = GONE
            if (working != null) postDelayed(slow, LONG)
            scroll.scrollTo(0, 0)
        }
    }

    private fun stages(now: String) {
        val names = listOf("backup" to "备份", "convert" to "换成新的格式", "check" to "核对有没有少")
        val at = names.indexOfFirst { it.first == now }.let { if (it < 0) names.size else it }
        names.forEachIndexed { i, (_, name) ->
            steps.addView(row(name, i - at), if (i == 0) below(0) else below(12))
        }
        // 读屏一次读完，换了一步再读一次
        steps.contentDescription = names.getOrNull(at)?.let { "第 ${at + 1} 步，共 ${names.size} 步：${it.second}" } ?: "升级好了，正在打开"
    }

    /** `place`：小于 0 是做完的，0 是正在做的。 */
    private fun row(name: String, place: Int) = LinearLayout(context).apply {
        gravity = Gravity.CENTER_VERTICAL
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS
        addView(Mark(context, tone, place, still), LinearLayout.LayoutParams(dp(18), dp(18)).apply { marginEnd = dp(12) })
        addView(text(15f, if (place == 0) ink else muted, bold = place == 0).apply { text = name })
    }

    private fun copy() {
        val all = "${title.text}\n${reason.text}"
        context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("wishledger", all))
    }

    private fun button(name: String, back: Int, front: Int, press: () -> Unit) = Button(context).apply {
        text = name
        textSize = 15f
        isAllCaps = false
        setTextColor(front)
        typeface = BOLD
        stateListAnimator = null
        minHeight = dp(48)
        setPadding(dp(16), dp(12), dp(16), dp(12))
        background = RippleDrawable(ColorStateList.valueOf(fade(front, 0.2f)), round(back, 26f), null)
        setOnClickListener { press() }
    }

    private fun text(size: Float, color: Int, bold: Boolean = false) = TextView(context).apply {
        textSize = size
        setTextColor(color)
        if (bold) typeface = BOLD
        setLineSpacing(0f, 1.15f)
        // 横过来、大字时一行不会太挤
        breakStrategy = android.graphics.text.LineBreaker.BREAK_STRATEGY_HIGH_QUALITY
    }

    private fun below(space: Int) = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(space) }
    private fun round(color: Int, radius: Float) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = radius * resources.displayMetrics.density
    }
    private fun dp(n: Int) = (n * resources.displayMetrics.density).toInt()

    /** 状态栏、手势条、缺口都让开；卡片最宽 440。 */
    override fun onApplyWindowInsets(all: WindowInsets): WindowInsets {
        val i = all.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
        setPadding(i.left + dp(20), i.top + dp(20), i.right + dp(20), i.bottom + dp(20))
        return all
    }

    override fun onMeasure(w: Int, h: Int) {
        val room = MeasureSpec.getSize(w) - paddingLeft - paddingRight
        card.layoutParams.width = minOf(room, dp(440))
        super.onMeasure(w, h)
    }

    override fun onSizeChanged(w: Int, h: Int, oldW: Int, oldH: Int) {
        val most = maxOf(w, h).toFloat()
        val r = most * 0.45f
        val colors = if (tone.dark) listOf(0x2e2578, 0x1b3a78, 0x4d1d4c) else listOf(0xcdc6ff, 0xc4d8ff, 0xffd6e4)
        val places = listOf(0f to -0.05f * most, w + 0.05f * most to 0.15f * most, 0.25f * most to h + 0.17f * most)
        for ((i, p) in light.withIndex()) {
            val c = colors[i]
            p.shader = RadialGradient(places[i].first, places[i].second, r, 0x80000000.toInt() or c, c, Shader.TileMode.CLAMP)
            p.isDither = true
        }
    }

    override fun onDraw(c: Canvas) {
        if (!tone.plain) for (p in light) c.drawRect(0f, 0f, width.toFloat(), height.toFloat(), p)
    }

    /** 从启动画面接过来：它的图标移到卡片里的位置，底色同时淡出，卡片淡入。 */
    fun takeOver(splash: SplashScreenView) {
        val from = splash.iconView
        if (still || from == null || from.width == 0) {
            if (still) splash.remove()
            else splash.animate().alpha(0f).setDuration(180).withEndAction(splash::remove)
            return
        }
        icon.alpha = 0f
        card.alpha = 0f
        viewTreeObserver.addOnPreDrawListener(object : ViewTreeObserver.OnPreDrawListener {
            override fun onPreDraw(): Boolean {
                viewTreeObserver.removeOnPreDrawListener(this)
                val a = IntArray(2).also(from::getLocationInWindow)
                val b = IntArray(2).also(icon::getLocationInWindow)
                // 启动画面的图标四周是空的，看得见的只占三分之二
                val size = icon.width * 1.5f / from.width
                val ease = PathInterpolator(0.2f, 0f, 0f, 1f)
                card.animate().alpha(1f).setStartDelay(60).setDuration(240)
                splash.background?.mutate()?.let { ground ->
                    ValueAnimator.ofInt(255, 0).setDuration(240).apply {
                        addUpdateListener { ground.alpha = it.animatedValue as Int }
                        start()
                    }
                }
                from.animate().scaleX(size).scaleY(size)
                    .translationXBy(b[0] + icon.width / 2f - (a[0] + from.width / 2f))
                    .translationYBy(b[1] + icon.height / 2f - (a[1] + from.height / 2f))
                    .setInterpolator(ease).setDuration(360).withEndAction {
                        icon.alpha = 1f
                        from.animate().alpha(0f).setDuration(120).withEndAction(splash::remove)
                    }
                return true
            }
        })
    }

    /** 收起：淡出，露出已经画好的网页。这时按下的由界面丢掉。 */
    fun leave() {
        if (still) drop() else animate().alpha(0f).setDuration(220).withEndAction(::drop)
    }

    fun drop() {
        removeCallbacks(slow)
        (parent as? FrameLayout)?.removeView(this)
    }

    private companion object {
        /** 过多久还没好就多说一句。 */
        const val LONG = 12_000L
        val BOLD: Typeface = Typeface.create(Typeface.DEFAULT, 600, false)
    }
}

private fun fade(color: Int, alpha: Float) = Color.argb((alpha * 255).toInt(), Color.red(color), Color.green(color), Color.blue(color))

/** 半透明的卡片：上边一线亮，四周一条细边，外面一层影子。影子不画在卡片下面，不然透出来是脏的。 */
private class Glass(at: Context, tone: Tone) : LinearLayout(at) {
    private val unit = resources.displayMetrics.density
    private val radius = 26 * unit
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = fade(if (tone.dark) 0xff17181b.toInt() else Color.WHITE, if (tone.plain) 1f else 0.64f)
    }
    private val edge = line(if (tone.dark) 0x24ffffff else 0x14000000)
    private val shine = line(if (tone.dark) 0x30ffffff else 0xd0ffffff.toInt())
    private val shade = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = if (tone.dark) 0x70000000 else 0x241a2430
        maskFilter = BlurMaskFilter(22 * unit, BlurMaskFilter.Blur.NORMAL)
    }
    private val shape = Path()
    private val box = RectF()

    init {
        setWillNotDraw(false)
        clipToOutline = false
    }

    private fun line(c: Int) = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeWidth = unit
        color = c
    }

    override fun onSizeChanged(w: Int, h: Int, oldW: Int, oldH: Int) {
        box.set(0f, 0f, w.toFloat(), h.toFloat())
        shape.reset()
        shape.addRoundRect(box, radius, radius, Path.Direction.CW)
    }

    override fun onDraw(c: Canvas) {
        c.save()
        c.clipOutPath(shape)
        c.translate(0f, 12 * unit)
        c.drawRoundRect(box, radius, radius, shade)
        c.restore()
        c.drawPath(shape, fill)
        val i = unit / 2
        c.drawRoundRect(i, i, box.right - i, box.bottom - i, radius - i, radius - i, edge)
        // 只有上边亮
        c.save()
        c.clipRect(0f, 0f, box.right, radius * 0.6f)
        c.drawRoundRect(i, i, box.right - i, box.bottom - i, radius - i, radius - i, shine)
        c.restore()
    }
}

/** 一步前面的记号：做完的打勾，正在做的在转，还没到的是空圈。 */
private class Mark(at: Context, tone: Tone, private val place: Int, private val still: Boolean) : View(at) {
    private val good = if (tone.dark) 0xff5fd0a5.toInt() else 0xff0f6e53.toInt()
    private val accent = if (tone.dark) 0xffb3a6ff.toInt() else 0xff6a4bd0.toInt()
    private val off = if (tone.dark) 0xff6a6f78.toInt() else 0xff8e939b.toInt()
    private val back = tone.back
    private val p = Paint(Paint.ANTI_ALIAS_FLAG).apply { strokeCap = Paint.Cap.ROUND }

    override fun onDraw(c: Canvas) {
        val s = width.toFloat()
        val w = s / 9
        p.strokeWidth = w
        p.style = Paint.Style.STROKE
        when {
            place > 0 -> ring(c, s, w, fade(off, 0.45f))
            place == 0 -> {
                ring(c, s, w, fade(accent, 0.25f))
                p.color = accent
                val at = if (still) 0f else SystemClock.uptimeMillis() % 900 / 900f * 360f
                c.drawArc(w / 2, w / 2, s - w / 2, s - w / 2, at - 90, 90f, false, p)
                if (!still) postInvalidateOnAnimation()
            }
            else -> {
                p.style = Paint.Style.FILL
                p.color = good
                c.drawCircle(s / 2, s / 2, s / 2, p)
                p.style = Paint.Style.STROKE
                p.color = back
                c.drawLines(floatArrayOf(.29f, .52f, .44f, .67f, .44f, .67f, .72f, .36f).map { it * s }.toFloatArray(), p)
            }
        }
    }

    private fun ring(c: Canvas, s: Float, w: Float, color: Int) {
        p.color = color
        c.drawCircle(s / 2, s / 2, (s - w) / 2, p)
    }
}
