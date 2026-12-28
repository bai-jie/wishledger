package app.wishledger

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

/** 下一次定时由系统到点叫醒。一直开着时也设：手机休眠时处理器会停。 */
object Alarms {
    const val RING = "app.wishledger.RING"

    private fun manager(c: Context) = c.getSystemService(AlarmManager::class.java)
    private fun ring(c: Context) = PendingIntent.getBroadcast(
        c, 0, Intent(c, Wake::class.java).setAction(RING),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    fun exact(c: Context) = manager(c).canScheduleExactAlarms()

    fun set(c: Context, next: Long?) {
        Choices.setNext(c, next)
        val m = manager(c)
        if (next == null) return m.cancel(ring(c))
        // 刚准许又收回时会抛出来
        runCatching {
            check(m.canScheduleExactAlarms())
            m.setExactAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, next, ring(c))
        }.onFailure { m.setAndAllowWhileIdle(AlarmManager.RTC_WAKEUP, next, ring(c)) }
    }
}

/** 闹钟响了、开机、更新了 app、改了时间或时区、准许或不许准点闹钟。 */
class Wake : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        when (i.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> {
                Alarms.set(c, Choices.next(c))
                // 一直开着的，开机时系统允许启动服务；更新后不许时，下次打开或到点再说
                if (Choices.keep(c)) KeepService.start(c)
            }
            AlarmManager.ACTION_SCHEDULE_EXACT_ALARM_PERMISSION_STATE_CHANGED -> Alarms.set(c, Choices.next(c))
            // 时间变了要重新算下一次，和到点了一样
            Alarms.RING, Intent.ACTION_TIME_CHANGED, Intent.ACTION_TIMEZONE_CHANGED ->
                // 准点闹钟、不受电池优化限制时系统才许从后台启动服务，它不限时间；不许就用后台任务
                if (!KeepService.start(c)) WakeJob.start(c)
        }
    }
}

/** 到点的做完就退。系统给它约十分钟，期间不让手机睡着。 */
class WakeJob : JobService() {
    override fun onStartJob(p: JobParameters): Boolean {
        var over = false
        fun check() {
            if (over || Core.state?.done() != true && Core.failure == null) return
            over = true
            Core.release(this)
            jobFinished(p, false)
        }
        Core.need(this, ::check)
        check()
        return true
    }

    /** 时间到了还没做完：让它做完手头的退出，等着批准的作废。 */
    override fun onStopJob(p: JobParameters): Boolean {
        Core.release(this)
        return false
    }

    companion object {
        fun start(c: Context) {
            val job = JobInfo.Builder(1, ComponentName(c, WakeJob::class.java))
            val s = c.getSystemService(JobScheduler::class.java)
            // 加急的名额用完了就排普通的
            if (s.schedule(job.setExpedited(true).build()) != JobScheduler.RESULT_SUCCESS) {
                s.schedule(job.setExpedited(false).setOverrideDeadline(0).build())
            }
        }
    }
}
