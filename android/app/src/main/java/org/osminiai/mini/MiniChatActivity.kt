package org.osminiai.mini

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge

class MiniChatActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        MiniState.clearUnread()
        renderIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        MiniState.clearUnread()
        renderIntent(intent)
    }

    private fun renderIntent(intent: Intent?) {
        val legacyBot = intent?.getStringExtra(EXTRA_BOT)?.takeIf { it.isNotBlank() }
        val agentId = intent?.getStringExtra(EXTRA_AGENT_ID)?.takeIf { it.isNotBlank() } ?: legacyBot
        val agentKind = intent?.getStringExtra(EXTRA_AGENT_KIND)?.takeIf { it.isNotBlank() }
            ?: if (legacyBot != null) UnifiedAgent.KIND_TEAM else UnifiedAgent.KIND_BUILTIN
        val agentName = intent?.getStringExtra(EXTRA_AGENT_NAME)?.takeIf { it.isNotBlank() } ?: agentId
        setContent {
            MiniTheme {
                UnifiedChatScreen(
                    initialAgentId = agentId,
                    initialAgentKind = agentKind,
                    initialAgentName = agentName,
                    onBack = { finish() },
                )
            }
        }
    }

    companion object {
        const val EXTRA_BOT = "org.osminiai.mini.extra.BOT"
        const val EXTRA_AGENT_ID = "org.osminiai.mini.extra.AGENT_ID"
        const val EXTRA_AGENT_KIND = "org.osminiai.mini.extra.AGENT_KIND"
        const val EXTRA_AGENT_NAME = "org.osminiai.mini.extra.AGENT_NAME"
    }
}