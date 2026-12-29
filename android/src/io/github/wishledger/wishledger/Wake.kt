package io.github.wishledger.wishledger

import android.app.AlarmManager
import android.app.PendingIntent
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent

/**
 * 下一次定时由系统到点叫醒。一直开着时也设：手机休眠时处理器会停。
 *
 * 除了到点的，还有一个后备的，不准点：用户收回“闹钟和提醒”时，系统取消准点的闹钟，也不告诉我们；
 * 核心也可能还没说出下一次就停了。
 */
object Alarms {
    const val RING = "io.github.wishledger.wishledger.RING"
    private const val MINUTE = 60_000L
    private const val LATE = 5 * MINUTE
    private const val RETRY = 15 * MINUTE

    private fun manager(c: Context) = c.getSystemService(AlarmManager::class.java)
    private fun pending(c: Context, id: Int) = PendingIntent.getBroadcast(
        c, id, Intent(c, Wake::class.java).setAction(RING),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )
    private fun main(c: Context) = pending(c, 0)
    private fun spare(c: Context) = pending(c, 1)
    private fun about(c: Context, time: Long, what: PendingIntent) =
        manager(c).setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, time, what)

    fun exact(c: Context) = manager(c).canScheduleExactAlarms()

    /** 核心说了下一次是几点，`null` 是没有。 */
    fun set(c: Context, next: Long?) {
        Choices.setNext(c, next)
        Choices.setFails(c, 0)
        val m = manager(c)
        if (next == null) {
            m.cancel(main(c))
            m.cancel(spare(c))
            return
        }
        // 刚准许又收回时会抛出来
        val exact = runCatching {
            check(m.canScheduleExactAlarms())
            m.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, next, main(c))
        }.isSuccess
        if (exact) return about(c, next + LATE, spare(c))
        about(c, next, main(c))
        m.cancel(spare(c))
    }

    /** 叫醒了，核心还没说出下一次：万一它说不出来，过一会儿再叫。它说了就由 [set] 换掉。 */
    fun guard(c: Context) = about(c, System.currentTimeMillis() + RETRY, spare(c))

    /** 核心启动不了，或老是自己停：以后再试，一次比一次晚，最晚隔 8 小时。 */
    fun later(c: Context) {
        if (Choices.next(c) == null) return
        val n = Choices.fails(c)
        Choices.setFails(c, n + 1)
        about(c, System.currentTimeMillis() + (RETRY shl minOf(n, 5)), spare(c))
    }
}

/** 闹钟响了、开机、更新了 app、改了时间或时区、准许了准点闹钟（收回时系统不说）。 */
class Wake : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        when (i.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> {
                Alarms.set(c, Choices.next(c))
                // 一直开着的，开机时系统允许启动服务；更新后不许时，下次打开或到点再说
                if (Choices.keep(c)) KeepService.start(c)
            }
            AlarmManager.ACTION_SCHEDULE_EXACT_ALARM_PERMISSION_STATE_CHANGED -> Alarms.set(c, Choices.next(c))
            Alarms.RING -> {
                val s = Core.state
                // 它开着，已经自己做了
                if (s?.done() == true) Alarms.set(c, s.next) else wake(c)
            }
            // 要重新算下一次；没有定时就不用
            Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED -> if (Choices.next(c) != null) {
                Core.recheck()
                wake(c)
            }
        }
    }

    private fun wake(c: Context) {
        Alarms.guard(c)
        // 准点闹钟、不受电池优化限制时系统才许从后台启动服务，它不限时间；不许就用后台任务
        if (!KeepService.start(c)) WakeJob.start(c)
    }
}

/** 到点的做完就退。系统只保证给它一分钟，更久要看当时的配额；期间不让手机睡着。 */
class WakeJob : JobService() {
    override fun onStartJob(p: JobParameters): Boolean {
        running = true
        var over = false
        fun check() {
            if (over || Core.state?.done() != true && Core.failure == null) return
            over = true
            running = false
            Core.release(this)
            jobFinished(p, false)
        }
        Core.need(this, ::check)
        check()
        return true
    }

    /** 时间到了还没做完：让它做完手头的退出，等着批准的作废。 */
    override fun onStopJob(p: JobParameters): Boolean {
        running = false
        Core.release(this)
        return false
    }

    companion object {
        /** 只在主线程上用。 */
        private var running = false

        fun start(c: Context) {
            // 再排一次系统会先停掉正在跑的；它会等新到点的也做完
            if (running) return
            val job = JobInfo.Builder(1, ComponentName(c, WakeJob::class.java))
            val s = c.getSystemService(JobScheduler::class.java)
            // 加急的名额用完了就排普通的
            if (s.schedule(job.setExpedited(true).build()) != JobScheduler.RESULT_SUCCESS) {
                s.schedule(job.setExpedited(false).setOverrideDeadline(0).build())
            }
        }
    }
}
