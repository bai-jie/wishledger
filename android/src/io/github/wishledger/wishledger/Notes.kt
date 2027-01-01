package io.github.wishledger.wishledger

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import org.json.JSONObject

/** 系统通知。弹哪些、写什么由核心决定；字都当原文显示，安卓不把它当标记。 */
object Notes {
    private const val WAITING = "waiting"
    private const val APPS = "apps"
    private const val RUNNING = "running"
    private const val ID = 1
    const val RUNNING_ID = 2
    /** 一组的那一条。 */
    private const val GROUP = 3

    private fun manager(c: Context) = c.getSystemService(NotificationManager::class.java)

    fun setUp(c: Context) = manager(c).createNotificationChannels(
        listOf(
            NotificationChannel(WAITING, "等你批准的请求", NotificationManager.IMPORTANCE_HIGH),
            NotificationChannel(APPS, "应用的通知", NotificationManager.IMPORTANCE_DEFAULT),
            NotificationChannel(RUNNING, "正在运行", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
        ),
    )

    private fun build(c: Context, channel: String, key: String, title: String, body: String, page: String?): Notification.Builder {
        val open = Intent(c, MainActivity::class.java)
            // 系统按它区分是不是同一个
            .setData(Uri.fromParts("wishledger", key, null))
            .setFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (page != null) open.putExtra(MainActivity.PAGE, page)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        return Notification.Builder(c, channel)
            .setSmallIcon(R.drawable.icon_small)
            .setContentTitle(title).setContentText(body)
            .setStyle(Notification.BigTextStyle().bigText(body))
            .setContentIntent(PendingIntent.getActivity(c, 0, open, flags))
            .setAutoCancel(true).setGroup(channel)
    }

    /** 核心要弹的一条。 */
    fun show(c: Context, v: JSONObject) {
        val key = v.getString("key")
        val quiet = v.getBoolean("quiet")
        // 只换字的那种，用户关掉了就不再弹
        if (quiet && manager(c).activeNotifications.none { it.tag == key }) return
        val channel = if (v.getBoolean("urgent")) WAITING else APPS
        val n = build(c, channel, key, v.getString("title"), v.getString("body"), v.getString("page"))
        manager(c).notify(key, ID, n.setOnlyAlertOnce(quiet).build())
        group(c, channel)
    }

    /** 自己分好组：系统替我们分的，点了只打开首页。 */
    private fun group(c: Context, channel: String) {
        val (title, page) = if (channel == WAITING) "等你批准的请求" to "approvals" else "应用的通知" to "timeline"
        val n = build(c, channel, channel, title, "", page).setGroupSummary(true)
            .setGroupAlertBehavior(Notification.GROUP_ALERT_CHILDREN)
        manager(c).notify(channel, GROUP, n.build())
    }

    /** `gone` 去掉以后，一组里没有别的了，那一条也去掉。 */
    private fun ungroup(c: Context, gone: Set<String?>) {
        val left = manager(c).activeNotifications.filter { it.id == ID && it.tag !in gone }.map { it.notification.group }
        for (g in listOf(WAITING, APPS)) if (g !in left) manager(c).cancel(g, GROUP)
    }

    /** app 自己要说的。 */
    fun own(c: Context, key: String, title: String, body: String, page: String) {
        manager(c).notify(key, ID, build(c, APPS, key, title, body, page).setOnlyAlertOnce(true).build())
        group(c, APPS)
    }

    fun allowed(c: Context) = manager(c).areNotificationsEnabled()

    fun close(c: Context, key: String) {
        if (manager(c).activeNotifications.none { it.id == ID && it.tag == key }) return
        manager(c).cancel(key, ID)
        ungroup(c, setOf(key))
    }

    /** 核心停了，等着的都作废了。 */
    fun closeWaiting(c: Context) {
        val gone = manager(c).activeNotifications.filter { it.id == ID && it.notification.group == WAITING }.map { it.tag }
        gone.forEach { manager(c).cancel(it, ID) }
        ungroup(c, gone.toSet())
    }

    /** 前台服务的那一条。 */
    fun running(c: Context, keep: Boolean, broken: Boolean): Notification {
        val title = if (broken) "wishledger 停了" else "wishledger 正在运行"
        val body = when {
            broken -> Core.STOPPED
            keep -> "应用会按时运行，和你的其他设备保持连接。要停，到“我的 → 在手机上”关掉“保持运行”。"
            else -> "做完手头的就停。"
        }
        return build(c, RUNNING, "running", title, body, if (broken) "apps" else if (keep) "phone" else null)
            .setOngoing(true).setAutoCancel(false).build()
    }

    fun update(c: Context, running: Notification) = manager(c).notify(RUNNING_ID, running)
}
