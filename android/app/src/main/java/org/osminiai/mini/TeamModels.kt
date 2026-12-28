package org.osminiai.mini

data class Attachment(val id: String, val name: String, val size: Long, val image: Boolean)

/** A bot update from `posts`. */
data class TeamPost(
    val id: String,
    val bot: String,
    val text: String,
    val at: Long,
    val links: List<String> = emptyList(),
    val files: List<Attachment> = emptyList(),
    val replyTo: String? = null,
    /** v1.9.2+: the bot is waiting on the user (question or approval). */
    val needsYou: Boolean = false,
    val question: String? = null,
    val options: List<String> = emptyList(),
    /** `"question"` or `"approval"`; normalised to `"question"` when [needsYou] and absent. */
    val needsYouKind: String? = null,
) {
    /** Stable identity even for legacy posts saved without an id. */
    val key: String get() = id.ifBlank { "legacy:$bot:$at:${text.hashCode()}" }

    /** Approval cards must be approved in the PC chat; never answered remotely. */
    val isApproval: Boolean get() = needsYou && needsYouKind.equals(KIND_APPROVAL, ignoreCase = true)

    /** Plain question the user can answer from the phone. */
    val isQuestion: Boolean get() = needsYou && !isApproval

    /** Question text when it adds something beyond [text] (avoids showing the same line twice). */
    val distinctQuestion: String?
        get() = question?.trim()?.takeIf { it.isNotEmpty() && it != text.trim() }

    companion object {
        const val KIND_QUESTION = "question"
        const val KIND_APPROVAL = "approval"
    }
}

/** A message the user sent from `messages`. */
data class TeamMessage(
    val id: String,
    val bot: String,
    val text: String,
    val at: Long,
    val status: String,
    val replyTo: String? = null,
    val replies: List<String> = emptyList(),
    val files: List<Attachment> = emptyList(),
)

data class TeamChat(
    val bots: List<String>,
    val posts: List<TeamPost>,
    val messages: List<TeamMessage>,
) {
    companion object {
        val EMPTY = TeamChat(emptyList(), emptyList(), emptyList())
    }
}

/** Short reference to the item something replies to. */
data class Quote(val id: String, val bot: String, val text: String, val mine: Boolean)

sealed class FeedItem {
    abstract val id: String
    abstract val bot: String
    abstract val at: Long
    abstract val quote: Quote?

    data class Bot(val post: TeamPost, override val quote: Quote?) : FeedItem() {
        override val id get() = post.key
        override val bot get() = post.bot
        override val at get() = post.at
    }

    data class Mine(val message: TeamMessage, override val quote: Quote?) : FeedItem() {
        override val id get() = message.id
        override val bot get() = message.bot
        override val at get() = message.at
    }
}
