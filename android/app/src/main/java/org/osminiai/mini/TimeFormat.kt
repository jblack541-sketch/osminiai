package org.osminiai.mini

import java.text.DateFormat
import java.util.Date

object TimeFormat {
    fun relative(atSeconds: Long, nowMillis: Long = System.currentTimeMillis()): String {
        if (atSeconds <= 0) return ""
        val diff = nowMillis / 1000 - atSeconds
        return when {
            diff < 45 -> "just now"
            diff < 3600 -> "${diff / 60}m ago"
            diff < 6 * 3600 -> "${diff / 3600}h ago"
            else -> DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(atSeconds * 1000))
        }
    }

    fun exact(atSeconds: Long): String =
        if (atSeconds <= 0) "" else DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.MEDIUM).format(Date(atSeconds * 1000))
}
