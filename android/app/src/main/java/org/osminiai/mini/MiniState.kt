package org.osminiai.mini

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update

enum class Connection { UNKNOWN, CONNECTED, ERROR }

/** Process-wide state shared by the overlay service and the activities. */
object MiniState {
    val unread = MutableStateFlow(0)
    val overlayRunning = MutableStateFlow(false)
    val latestChat = MutableStateFlow<TeamChat?>(null)
    val connection = MutableStateFlow(Connection.UNKNOWN)

    fun addUnread(n: Int) = unread.update { it + n }
    fun clearUnread() { unread.value = 0 }
}
