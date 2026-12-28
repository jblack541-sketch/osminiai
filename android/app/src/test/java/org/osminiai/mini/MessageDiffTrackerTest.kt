package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MessageDiffTrackerTest {
    private fun post(id: String, at: Long = 1, bot: String = "coder") = TeamPost(id, bot, "msg $id", at)

    @Test
    fun firstLoadSeedsWithoutNotifying() {
        val t = MessageDiffTracker()
        assertFalse(t.seeded)
        assertTrue(t.update(listOf(post("a"), post("b"), post("c"))).isEmpty())
        assertTrue(t.seeded)
    }

    @Test
    fun firstLoadOfEmptyChatStillSeeds() {
        val t = MessageDiffTracker()
        assertTrue(t.update(emptyList()).isEmpty())
        assertEquals(listOf("x"), t.update(listOf(post("x"))).map { it.id })
    }

    @Test
    fun subsequentPollDetectsOnlyNewPosts() {
        val t = MessageDiffTracker()
        t.update(listOf(post("a", 1), post("b", 2)))
        val fresh = t.update(listOf(post("a", 1), post("b", 2), post("d", 4), post("c", 3)))
        assertEquals(listOf("c", "d"), fresh.map { it.id }) // chronological
    }

    @Test
    fun duplicatePollsEmitNothing() {
        val t = MessageDiffTracker()
        t.update(listOf(post("a")))
        assertEquals(1, t.update(listOf(post("a"), post("b"))).size)
        assertTrue(t.update(listOf(post("a"), post("b"))).isEmpty())
        assertTrue(t.update(listOf(post("a"), post("b"))).isEmpty())
    }

    @Test
    fun duplicateIdsWithinOnePollCountOnce() {
        val t = MessageDiffTracker()
        t.update(emptyList())
        assertEquals(1, t.update(listOf(post("z"), post("z"))).size)
    }

    @Test
    fun postsDroppedFromServerWindowDoNotReappearAsNew() {
        val t = MessageDiffTracker()
        t.update(listOf(post("a"), post("b")))
        assertTrue(t.update(listOf(post("b"))).isEmpty())
        assertTrue(t.update(listOf(post("a"), post("b"))).isEmpty())
    }

    @Test
    fun legacyPostsWithoutIdUseStableKey() {
        val t = MessageDiffTracker()
        val legacy = TeamPost("", "bot", "hello", 42)
        t.update(listOf(legacy))
        assertTrue(t.update(listOf(legacy.copy())).isEmpty())
        assertEquals(1, t.update(listOf(legacy, TeamPost("", "bot", "hello again", 43))).size)
    }

    @Test
    fun resetReseeds() {
        val t = MessageDiffTracker()
        t.update(listOf(post("a")))
        t.reset()
        assertTrue(t.update(listOf(post("a"), post("b"))).isEmpty())
    }
}
