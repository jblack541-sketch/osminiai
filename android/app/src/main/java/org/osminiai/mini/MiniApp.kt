package org.osminiai.mini

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager

class MiniApp : Application() {
    override fun onCreate() {
        super.onCreate()
        MiniVoicePlayer.init(this)
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(Notifications.CHANNEL_OVERLAY, "Mini bubble", NotificationManager.IMPORTANCE_LOW).apply {
                description = "Keeps Mini pinned to your screen"
                setShowBadge(false)
            }
        )
        nm.createNotificationChannel(
            NotificationChannel(Notifications.CHANNEL_MESSAGES, "Team messages", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "New replies from your bots"
                enableVibration(true)
            }
        )
    }
}
