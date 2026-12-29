package io.github.wishledger.wishledger

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log

/** 前台服务：用户打开了“保持运行”就一直开着，否则做完手头的就停。 */
class KeepService : Service() {
    private lateinit var lock: PowerManager.WakeLock
    /** 只停到这一次为止：停的时候又有新的要它启动，就接着开。 */
    private var last = 0
    /** 通知上写的是核心停了。 */
    private var broken = false

    override fun onBind(i: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        lock = getSystemService(PowerManager::class.java)
            .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "wishledger:run")
        lock.setReferenceCounted(false)
    }

    override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
        last = id
        val keep = Choices.keep(this)
        try {
            // 这一种是 Android 14 才有的，以前的照清单里写的
            val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
            } else {
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MANIFEST
            }
            startForeground(Notes.RUNNING_ID, Notes.running(this, keep, broken), type)
        } catch (e: IllegalStateException) {
            // 系统自己重新启动它时也可能不许；已经设的闹钟还会叫醒
            Log.w("wishledger", "不能开着前台服务", e)
            stopSelf(id)
            return START_NOT_STICKY
        }
        // 核心还没有说现在怎样，先不让手机睡着
        awake(true)
        Core.need(this, ::changed)
        changed()
        return if (keep) START_STICKY else START_NOT_STICKY
    }

    private fun awake(yes: Boolean) = if (yes) lock.acquire(BUSY) else lock.release()

    private fun changed() {
        val done = Core.state?.done() == true || Core.failure != null
        awake(!done)
        if (done && !Choices.keep(this)) return stopSelf(last)
        if (broken == (Core.failure != null)) return
        broken = !broken
        Notes.update(this, Notes.running(this, Choices.keep(this), broken))
    }

    override fun onDestroy() {
        Core.release(this)
        awake(false)
        super.onDestroy()
    }

    companion object {
        /** 一次最多不让手机睡这么久：等用户批准可能要很久。 */
        private const val BUSY = 600_000L

        /** 系统不许从后台启动时返回 false。 */
        fun start(c: Context): Boolean = try {
            c.startForegroundService(Intent(c, KeepService::class.java))
            true
        } catch (e: IllegalStateException) {
            Log.i("wishledger", "现在不能启动前台服务：${e.message}")
            false
        }
    }
}
