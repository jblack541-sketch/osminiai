package org.osminiai.mini

import org.json.JSONArray
import org.json.JSONObject

object TeamParser {

    fun parseChat(json: String): TeamChat {
        val root = JSONObject(json)
        val posts = root.optJSONArray("posts").objects().map(::parsePost)
        val messages = root.optJSONArray("messages").objects().map(::parseMessage)
        val bots = LinkedHashSet<String>()
        when (val b = root.opt("bots")) {
            is JSONArray -> for (i in 0 until b.length()) b.optString(i, "").takeIf { it.isNotBlank() }?.let(bots::add)
            is JSONObject -> b.keys().forEach { if (it.isNotBlank()) bots += it }
        }
        posts.forEach { if (it.bot.isNotBlank()) bots += it.bot }
        messages.forEach { if (it.bot.isNotBlank()) bots += it.bot }
        // Older hubs also included this system byline in the explicit bot list.
        bots.remove("OSminiAI Watchdog")
        return TeamChat(bots.toList(), posts, messages)
    }

    private fun parsePost(o: JSONObject): TeamPost {
        val needsYou = o.optFlag("needs_you")
        return parsePost(o, needsYou)
    }

    private fun parsePost(o: JSONObject, needsYou: Boolean) = TeamPost(
        id = o.optString("id", ""),
        bot = o.optString("bot", ""),
        text = o.optString("doing", o.optString("text", "")),
        at = normalizeTime(o.optLong("at", 0L)),
        links = o.optJSONArray("links").strings(),
        files = parseFiles(o),
        replyTo = o.optNullableString("reply_to"),
        needsYou = needsYou,
        question = o.optNullableString("question")?.trim(),
        options = o.optJSONArray("options").strings().map { it.trim() }.filter { it.isNotEmpty() }.distinct(),
        needsYouKind = o.optNullableString("needs_you_kind")?.trim()?.lowercase()
            ?: if (needsYou) TeamPost.KIND_QUESTION else null,
    )

    /** Accepts JSON booleans plus the occasional "true"/1 from hand-written bots. */
    private fun JSONObject.optFlag(key: String): Boolean = when (val v = opt(key)) {
        is Boolean -> v
        is Number -> v.toInt() != 0
        is String -> v.equals("true", ignoreCase = true) || v == "1"
        else -> false
    }

    private fun parseFiles(o: JSONObject) = o.optJSONArray("files").objects().map {
            Attachment(
                id = it.optString("id", ""),
                name = it.optString("name", "file"),
                size = it.optLong("size", 0L),
                image = it.optBoolean("image", false),
            )
        }.filter { it.id.isNotBlank() }

    private fun parseMessage(o: JSONObject) = TeamMessage(
        id = o.optString("id", ""),
        bot = o.optString("bot", ""),
        text = o.optString("text", ""),
        at = normalizeTime(o.optLong("at", 0L)),
        status = o.optString("status", "pending"),
        replyTo = o.optNullableString("reply_to"),
        files = parseFiles(o),
        replies = o.optJSONArray("replies").strings(),
    )

    /** Server stores unix seconds; tolerate milliseconds too. */
    fun normalizeTime(at: Long): Long = if (at > 100_000_000_000L) at / 1000 else at

    /**
     * Merge posts + messages into one chronological feed (oldest first), optionally filtered
     * to one bot (`null` = All bots), resolving `reply_to` references into [Quote]s.
     */
    fun feed(chat: TeamChat, bot: String? = null): List<FeedItem> {
        val postsById = chat.posts.filter { it.id.isNotBlank() }.associateBy { it.id }
        val messagesById = chat.messages.filter { it.id.isNotBlank() }.associateBy { it.id }
        // Reverse links: a message's `replies` lists posts answering it.
        val repliedMessage = HashMap<String, TeamMessage>()
        chat.messages.forEach { m -> m.replies.forEach { repliedMessage.putIfAbsent(it, m) } }

        fun quoteFor(ref: String?): Quote? {
            if (ref.isNullOrBlank()) return null
            messagesById[ref]?.let { return Quote(it.id, it.bot, it.text, mine = true) }
            postsById[ref]?.let { return Quote(it.id, it.bot, it.text, mine = false) }
            return null
        }

        val items = ArrayList<Pair<Int, FeedItem>>()
        chat.messages.forEach { m -> items += 0 to FeedItem.Mine(m, quoteFor(m.replyTo)) }
        chat.posts.forEach { p ->
            val q = quoteFor(p.replyTo)
                ?: repliedMessage[p.id]?.let { Quote(it.id, it.bot, it.text, mine = true) }
            items += 1 to FeedItem.Bot(p, q)
        }
        return items
            .asSequence()
            .filter { bot == null || it.second.bot == bot }
            // Same second: the user's message precedes the bot's answer.
            .sortedWith(compareBy<Pair<Int, FeedItem>>({ it.second.at }, { it.first }))
            .map { it.second }
            .toList()
    }

    fun postById(chat: TeamChat, id: String?): TeamPost? =
        if (id.isNullOrBlank()) null else chat.posts.firstOrNull { it.key == id }

    private fun JSONArray?.objects(): List<JSONObject> =
        if (this == null) emptyList() else (0 until length()).mapNotNull { optJSONObject(it) }

    private fun JSONArray?.strings(): List<String> =
        if (this == null) emptyList() else (0 until length()).mapNotNull { i ->
            if (isNull(i)) null else optString(i, "").takeIf { it.isNotBlank() }
        }

    private fun JSONObject.optNullableString(key: String): String? =
        if (!has(key) || isNull(key)) null else optString(key, "").takeIf { it.isNotBlank() }
}
