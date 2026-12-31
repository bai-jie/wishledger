package io.github.wishledger.wishledger

import android.app.ActivityManager
import android.app.Application
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import kotlin.math.abs

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Notes.setUp(this)
        Core.setUp(this)
        // 上次被系统结束时留下的，那些请求已经作废
        Notes.closeWaiting(this)
        noticeStopped()
        val started = System.currentTimeMillis()
        Thread {
            Update.clean(this, started)
            SharedFiles.clean(this)
            Photos.clean(this, all = false)
        }.start()
    }

    /** 用户在系统里停掉了正在“保持运行”的 app：照用户的意思，不再自己开着，说一声怎么恢复。 */
    private fun noticeStopped() {
        val last = getSystemService(ActivityManager::class.java)
            .getHistoricalProcessExitReasons(packageName, 0, 10)
            .firstOrNull { it.processName == packageName } ?: return
        if (last.timestamp <= Choices.seenExit(this)) return
        Choices.setSeenExit(this, last.timestamp)
        if (last.reason != ApplicationExitInfo.REASON_USER_REQUESTED || !Choices.keep(this)) return
        if (updated(last.timestamp)) return
        Choices.setKeep(this, on = false, stopped = true)
        Notes.own(this, "stopped", "不再保持运行了", "你在系统里停掉了 wishledger，以后到点才由系统叫醒。想让它一直开着，到“我的 → 在手机上”重新打开。", "phone")
    }

    /** Android 13 把更新 app 时的结束也说成用户要的。 */
    private fun updated(exit: Long) = Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
        abs(packageManager.getPackageInfo(packageName, 0).lastUpdateTime - exit) < 60_000
}

/** 用户的选择，和要记住的几样。账本在核心那边，这里没有内容。 */
object Choices {
    private fun all(c: Context) = c.getSharedPreferences("phone", Context.MODE_PRIVATE)

    fun keep(c: Context) = all(c).getBoolean("keep", false)
    /** 用户上次在系统里停掉了它。 */
    fun stopped(c: Context) = all(c).getBoolean("stopped", false)
    fun setKeep(c: Context, on: Boolean, stopped: Boolean = false) =
        all(c).edit().putBoolean("keep", on).putBoolean("stopped", stopped).apply()

    /** 页面上次的底色和深浅，第一屏出来前先用，免得闪一下别的颜色；系统换过深浅就不算。 */
    fun ground(c: Context, night: Boolean): Pair<Int, Boolean>? = all(c).run {
        if (!contains("back") || getBoolean("night", false) != night) null
        else Pair(getInt("back", 0), getBoolean("dark", false))
    }
    fun setGround(c: Context, back: Int, dark: Boolean, night: Boolean) =
        all(c).edit().putInt("back", back).putBoolean("dark", dark).putBoolean("night", night).apply()

    /** 说明过一次“不允许通知就看不到提醒”，不再弹。 */
    fun explained(c: Context) = all(c).getBoolean("explained", false)
    fun setExplained(c: Context) = all(c).edit().putBoolean("explained", true).apply()

    fun seenExit(c: Context) = all(c).getLong("seen_exit", 0)
    fun setSeenExit(c: Context, time: Long) = all(c).edit().putLong("seen_exit", time).apply()

    /** 下一次定时；手机重启后闹钟没了，照它重新设。 */
    fun next(c: Context): Long? = all(c).getLong("next", 0).takeIf { it > 0 }
    fun setNext(c: Context, time: Long?) = all(c).edit().putLong("next", time ?: 0).apply()

    /** 核心连着几次没能说出下一次。 */
    fun fails(c: Context) = all(c).getInt("fails", 0)
    fun setFails(c: Context, n: Int) = all(c).edit().putInt("fails", n).apply()
}
