package org.osminiai.mini

/**
 * Detects bot posts that appeared since the previous poll.
 * The first call only seeds what's already there so pinning Mini never floods notifications.
 */
class MessageDiffTracker(private val maxRemembered: Int = 5000) {
    private val seen = LinkedHashSet<String>()
    var seeded: Boolean = false
        private set

    @Synchronized
    fun update(posts: List<TeamPost>): List<TeamPost> {
        if (!seeded) {
            posts.forEach { seen += it.key }
            seeded = true
            trim()
            return emptyList()
        }
        val fresh = posts.filter { seen.add(it.key) }.distinctBy { it.key }.sortedBy { it.at }
        trim()
        return fresh
    }

    @Synchronized
    fun reset() {
        seen.clear()
        seeded = false
    }

    private fun trim() {
        val it = seen.iterator()
        while (seen.size > maxRemembered && it.hasNext()) {
            it.next(); it.remove()
        }
    }
}
