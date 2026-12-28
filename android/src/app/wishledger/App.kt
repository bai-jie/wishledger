package app.wishledger

import android.app.ActivityManager
import android.app.Application
import android.app.ApplicationExitInfo
import android.content.Context

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Notes.setUp(this)
        Core.setUp(this)
        noticeStopped()
    }

    /** 用户在系统里停掉了正在“保持运行”的 app：照用户的意思，不再自己开着，说一声怎么恢复。 */
    private fun noticeStopped() {
        val last = getSystemService(ActivityManager::class.java)
            .getHistoricalProcessExitReasons(packageName, 0, 10)
            .firstOrNull { it.processName == packageName } ?: return
        if (last.timestamp <= Choices.seenExit(this)) return
        Choices.setSeenExit(this, last.timestamp)
        if (last.reason != ApplicationExitInfo.REASON_USER_REQUESTED || !Choices.keep(this)) return
        Choices.setKeep(this, on = false, stopped = true)
        Notes.own(this, "stopped", "不再保持运行了", "你在系统里停掉了 wishledger，以后到点才由系统叫醒。想让它一直开着，到设置里重新打开。", "settings")
    }
}

/** 用户的选择，和要记住的几样。账本在核心那边，这里没有内容。 */
object Choices {
    private fun all(c: Context) = c.getSharedPreferences("phone", Context.MODE_PRIVATE)

    fun keep(c: Context) = all(c).getBoolean("keep", false)
    /** 用户上次在系统里停掉了它。 */
    fun stopped(c: Context) = all(c).getBoolean("stopped", false)
    fun setKeep(c: Context, on: Boolean, stopped: Boolean = false) =
        all(c).edit().putBoolean("keep", on).putBoolean("stopped", stopped).apply()

    fun seenExit(c: Context) = all(c).getLong("seen_exit", 0)
    fun setSeenExit(c: Context, time: Long) = all(c).edit().putLong("seen_exit", time).apply()

    /** 下一次定时；手机重启后闹钟没了，照它重新设。 */
    fun next(c: Context): Long? = all(c).getLong("next", 0).takeIf { it > 0 }
    fun setNext(c: Context, time: Long?) = all(c).edit().putLong("next", time ?: 0).apply()
}
