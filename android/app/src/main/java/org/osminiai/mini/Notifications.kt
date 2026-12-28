package org.osminiai.mini

import android.Manifest
import android.app.Notification
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

object Notifications {
    const val CHANNEL_OVERLAY = "mini_overlay"
    const val CHANNEL_MESSAGES = "mini_messages"
    const val OVERLAY_ID = 7429
    private const val SUMMARY_ID = 7430
    private const val GROUP = "org.osminiai.mini.MESSAGES"

    fun canPost(context: Context): Boolean =
        (Build.VERSION.SDK_INT < 33 ||
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) &&
            NotificationManagerCompat.from(context).areNotificationsEnabled()

    fun chatIntent(context: Context, bot: String?): PendingIntent {
        val intent = Intent(context, MiniChatActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            .putExtra(MiniChatActivity.EXTRA_BOT, bot)
        return PendingIntent.getActivity(
            context, bot?.hashCode() ?: 0, intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    fun overlay(context: Context): Notification {
        val unpin = PendingIntent.getService(
            context, 1,
            Intent(context, MiniOverlayService::class.java).setAction(MiniOverlayService.ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(context, CHANNEL_OVERLAY)
            .setSmallIcon(R.drawable.ic_stat_mini)
            .setContentTitle("Mini is pinned — tap to open chat")
            .setContentText("Listening for Team replies")
            .setContentIntent(chatIntent(context, null))
            .setOngoing(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(R.drawable.ic_close, "Unpin", unpin)
            .build()
    }

    fun newPost(context: Context, post: TeamPost) {
        if (!canPost(context)) return
        val title = PostFormat.notificationTitle(post)
        val snippet = PostFormat.notificationText(post)
        val n = NotificationCompat.Builder(context, CHANNEL_MESSAGES)
            .setSmallIcon(R.drawable.ic_stat_mini)
            .setContentTitle(title)
            .setContentText(snippet.replace('\n', ' ').take(200))
            .setStyle(NotificationCompat.BigTextStyle().setBigContentTitle(title).bigText(snippet.take(1000)))
            .setContentIntent(chatIntent(context, post.bot.ifBlank { null }))
            .setAutoCancel(true)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setGroup(GROUP)
            .setWhen(if (post.at > 0) post.at * 1000 else System.currentTimeMillis())
            .setShowWhen(true)
            .setColor(if (post.needsYou) 0xFFF59E0B.toInt() else 0xFF9B6BFF.toInt())
            .build()
        val summary = NotificationCompat.Builder(context, CHANNEL_MESSAGES)
            .setSmallIcon(R.drawable.ic_stat_mini)
            .setContentTitle("Mini Team")
            .setContentIntent(chatIntent(context, null))
            .setGroup(GROUP)
            .setGroupSummary(true)
            .setAutoCancel(true)
            .setSilent(true)
            .build()
        try {
            val nm = NotificationManagerCompat.from(context)
            // Needs-you posts get their own slot so a later routine update can't replace them.
            nm.notify(if (post.needsYou) "needs:${post.key}" else "bot:${post.bot}", 1, n)
            nm.notify(SUMMARY_ID, summary)
        } catch (_: SecurityException) {
        }
    }

    fun clearMessages(context: Context) {
        val nm = NotificationManagerCompat.from(context)
        nm.activeNotifications.filter { it.id != OVERLAY_ID }.forEach { nm.cancel(it.tag, it.id) }
    }
}
