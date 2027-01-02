package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TeamParserTest {

    @Test
    fun watchdogIsOnlyAPostAuthor() {
        val chat = TeamParser.parseChat(
            """{"bots":["OSminiAI Watchdog","QA"],"posts":[{"bot":"OSminiAI Watchdog","doing":"alert"}]}"""
        )
        assertEquals(listOf("QA"), chat.bots)
        assertEquals("OSminiAI Watchdog", chat.posts.single().bot)
    }

    private val sample = """
    {
      "bots": ["coder", "researcher"],
      "runs": [],
      "posts": [
        {"id":"p1","bot":"coder","doing":"Started refactor","using_osminiai":true,"usage":null,"at":1700000100,
         "links":["https://example.com/pr/1"],"files":[],"reply_to":null},
        {"id":"p2","bot":"researcher","doing":"Found 3 papers","at":1700000300,"links":[],
         "files":[{"id":"f1","name":"chart.png","size":2048,"image":true},{"id":"f2","name":"notes.txt","size":10,"image":false}]},
        {"id":"p3","bot":"coder","doing":"Done, tests pass","at":1700000500,"links":[],"files":[],"reply_to":"m1"}
      ],
      "messages": [
        {"id":"m1","bot":"coder","text":"Please also add tests","at":1700000200,"status":"replied","run":null,"replies":["p3"]},
        {"id":"m2","bot":"researcher","text":"Summarise them","at":1700000400,"status":"pending","replies":[],"reply_to":"p2"}
      ]
    }
    """.trimIndent()

    @Test
    fun parsesPostsMessagesAndBots() {
        val chat = TeamParser.parseChat(sample)
        assertEquals(listOf("coder", "researcher"), chat.bots)
        assertEquals(3, chat.posts.size)
        assertEquals(2, chat.messages.size)

        val p1 = chat.posts[0]
        assertEquals("p1", p1.id)
        assertEquals("Started refactor", p1.text)
        assertEquals(1700000100L, p1.at)
        assertEquals(listOf("https://example.com/pr/1"), p1.links)
        assertNull(p1.replyTo)

        val p2 = chat.posts[1]
        assertEquals(2, p2.files.size)
        assertTrue(p2.files[0].image)
        assertEquals("chart.png", p2.files[0].name)
        assertEquals(2048L, p2.files[0].size)
        assertFalse(p2.files[1].image)

        val m1 = chat.messages[0]
        assertEquals("replied", m1.status)
        assertEquals(listOf("p3"), m1.replies)
        assertEquals("p2", chat.messages[1].replyTo)
    }

    @Test
    fun mergesChronologically() {
        val feed = TeamParser.feed(TeamParser.parseChat(sample))
        assertEquals(listOf("p1", "m1", "p2", "m2", "p3"), feed.map { it.id })
        assertTrue(feed[0] is FeedItem.Bot)
        assertTrue(feed[1] is FeedItem.Mine)
        assertEquals(feed.map { it.at }.sorted(), feed.map { it.at })
    }

    @Test
    fun filtersByBot() {
        val chat = TeamParser.parseChat(sample)
        val coder = TeamParser.feed(chat, "coder")
        assertEquals(listOf("p1", "m1", "p3"), coder.map { it.id })
        assertTrue(coder.all { it.bot == "coder" })
        val researcher = TeamParser.feed(chat, "researcher")
        assertEquals(listOf("p2", "m2"), researcher.map { it.id })
        assertEquals(5, TeamParser.feed(chat, null).size)
        assertTrue(TeamParser.feed(chat, "nobody").isEmpty())
    }

    @Test
    fun resolvesReplyToLinkage() {
        val feed = TeamParser.feed(TeamParser.parseChat(sample)).associateBy { it.id }
        // Bot post answering the user's message.
        val p3 = feed.getValue("p3")
        assertEquals("m1", p3.quote?.id)
        assertTrue(p3.quote!!.mine)
        assertEquals("Please also add tests", p3.quote!!.text)
        // User message replying to a bot post.
        val m2 = feed.getValue("m2")
        assertEquals("p2", m2.quote?.id)
        assertFalse(m2.quote!!.mine)
        assertEquals("researcher", m2.quote!!.bot)
        // No reply target.
        assertNull(feed.getValue("p1").quote)
        assertNull(feed.getValue("m1").quote)
    }

    @Test
    fun repliesArrayLinksPostWithoutReplyTo() {
        val json = """{"bots":["a"],"posts":[{"id":"p9","bot":"a","doing":"answer","at":20}],
            "messages":[{"id":"m9","bot":"a","text":"question","at":10,"status":"replied","replies":["p9"]}]}"""
        val feed = TeamParser.feed(TeamParser.parseChat(json))
        assertEquals("m9", feed.last().quote?.id)
    }

    @Test
    fun unknownReplyTargetIsIgnored() {
        val json = """{"bots":[],"posts":[{"id":"p1","bot":"a","doing":"x","at":1,"reply_to":"gone"}],"messages":[]}"""
        assertNull(TeamParser.feed(TeamParser.parseChat(json)).single().quote)
    }

    @Test
    fun sameSecondPutsUserMessageFirst() {
        val json = """{"bots":["a"],"posts":[{"id":"p1","bot":"a","doing":"reply","at":50}],
            "messages":[{"id":"m1","bot":"a","text":"ask","at":50,"status":"replied","replies":[]}]}"""
        assertEquals(listOf("m1", "p1"), TeamParser.feed(TeamParser.parseChat(json)).map { it.id })
    }

    @Test
    fun toleratesMissingFieldsAndBotsObject() {
        val json = """{"bots":{"alpha":{},"beta":{}},"posts":[{"bot":"gamma","doing":"legacy","at":1700000000000}]}"""
        val chat = TeamParser.parseChat(json)
        assertEquals(listOf("alpha", "beta", "gamma"), chat.bots)
        assertTrue(chat.messages.isEmpty())
        val post = chat.posts.single()
        assertEquals(1700000000L, post.at) // milliseconds normalised to seconds
        assertTrue(post.key.startsWith("legacy:"))
        assertTrue(post.links.isEmpty())
    }

    @Test
    fun emptyChat() {
        val chat = TeamParser.parseChat("{}")
        assertTrue(chat.bots.isEmpty())
        assertTrue(TeamParser.feed(chat).isEmpty())
    }
}
