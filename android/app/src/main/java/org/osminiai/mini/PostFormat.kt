package org.osminiai.mini

/** Pure text formatting for notifications and read-aloud (JVM unit-testable, no Android deps). */
object PostFormat {
    const val BADGE_NEEDS_YOU = "Needs you"
    const val BADGE_APPROVAL = "Approval needed"
    const val APPROVAL_NOTICE = "Approval cards can't be answered remotely — open in chat to approve."

    fun badge(post: TeamPost): String? = when {
        !post.needsYou -> null
        post.isApproval -> BADGE_APPROVAL
        else -> BADGE_NEEDS_YOU
    }

    private fun clean(s: String?) = s.orEmpty().replace(Regex("\\s+"), " ").trim()

    private fun botName(post: TeamPost) = post.bot.ifBlank { "Mini Team" }

    /** The question if present, otherwise the post text. */
    private fun questionOrText(post: TeamPost) = clean(post.question).ifEmpty { clean(post.text) }

    fun notificationTitle(post: TeamPost): String =
        badge(post)?.let { "$it — ${botName(post)}" } ?: botName(post)

    fun notificationText(post: TeamPost): String {
        if (!post.needsYou) {
            return clean(post.text).ifEmpty {
                if (post.files.isNotEmpty()) "Sent ${post.files.size} attachment(s)" else "New update"
            }
        }
        val parts = ArrayList<String>()
        val q = questionOrText(post)
        val doing = clean(post.text)
        if (doing.isNotEmpty() && doing != q) parts += doing
        if (q.isNotEmpty()) parts += q
        if (post.isApproval) {
            parts += "Open in chat to approve."
        } else if (post.options.isNotEmpty()) {
            parts += "Options: " + post.options.joinToString(" · ")
        }
        return parts.joinToString("\n").ifEmpty { if (post.isApproval) "Approval needed" else "A bot needs your answer" }
    }

    /** One spoken announcement for a post. */
    fun speech(post: TeamPost): String {
        val bot = post.bot.ifBlank { null }
        if (!post.needsYou) {
            val body = clean(post.text).ifEmpty { "sent an attachment" }
            return if (bot == null) body else "$bot says: $body"
        }
        val who = bot ?: "A bot"
        val q = questionOrText(post).trimEnd('.', ' ').ifEmpty { null }
        return if (post.isApproval) {
            buildString {
                append("Approval needed. $who is waiting for your approval")
                if (q != null) append(": $q")
                append(if (q?.endsWith("?") == true) " " else ". ")
                append("Open the chat on your PC to approve.")
            }
        } else {
            buildString {
                append("$who needs you. ")
                append(if (q != null) "Question: $q" else "Please reply")
                if (q == null || !q.endsWith("?")) append(".")
                if (post.options.isNotEmpty()) {
                    append(" Options: ")
                    append(post.options.joinToString(", ", limit = 6))
                    append(".")
                }
            }
        }
    }

    /** Read-aloud for a batch of new posts: needs-you items first, then the latest updates. */
    fun batchSpeech(fresh: List<TeamPost>, max: Int = 3): String {
        val (urgent, rest) = fresh.partition { it.needsYou }
        val chosen = (urgent.takeLast(max) + rest.takeLast((max - urgent.size).coerceAtLeast(0)))
        return chosen.joinToString(" ") { speech(it).let { s -> if (s.endsWith(".") || s.endsWith("?")) s else "$s." } }
    }
}
