package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NeedsYouTest {

    private fun chatWith(vararg posts: String) =
        TeamParser.parseChat("""{"bots":["coder"],"posts":[${posts.joinToString(",")}],"messages":[]}""")

    private val questionPost = """
        {"id":"q1","bot":"coder","doing":"Refactor ready","at":1700000100,
         "links":["https://example.com/pr/7"],"files":[],
         "needs_you":true,"question":"Merge now or wait for CI?",
         "options":["Merge now","Wait for CI"],"needs_you_kind":"question"}
    """.trimIndent()

    private val approvalPost = """
        {"id":"a1","bot":"deployer","doing":"Deploy to prod","at":1700000200,
         "links":["https://example.com/approve/42","https://example.com/diff/42"],
         "needs_you":true,"question":"Approve production deploy?","needs_you_kind":"approval"}
    """.trimIndent()

    private val legacyPost = """
        {"id":"p1","bot":"coder","doing":"Started refactor","using_osminiai":true,"usage":null,
         "at":1700000050,"links":["https://example.com/pr/1"],"files":[],"reply_to":null}
    """.trimIndent()

    @Test
    fun parsesPlainQuestionPost() {
        val p = chatWith(questionPost).posts.single()
        assertTrue(p.needsYou)
        assertEquals("Merge now or wait for CI?", p.question)
        assertEquals(listOf("Merge now", "Wait for CI"), p.options)
        assertEquals("question", p.needsYouKind)
        assertEquals(listOf("https://example.com/pr/7"), p.links)
        assertEquals("Refactor ready", p.text)
        assertTrue(p.isQuestion)
        assertFalse(p.isApproval)
        assertEquals("Merge now or wait for CI?", p.distinctQuestion)
        assertEquals(PostFormat.BADGE_NEEDS_YOU, PostFormat.badge(p))
    }

    @Test
    fun parsesApprovalCard() {
        val p = chatWith(approvalPost).posts.single()
        assertTrue(p.needsYou)
        assertEquals("approval", p.needsYouKind)
        assertTrue(p.isApproval)
        assertFalse(p.isQuestion)
        assertEquals(listOf("https://example.com/approve/42", "https://example.com/diff/42"), p.links)
        assertTrue(p.options.isEmpty())
        assertEquals(PostFormat.BADGE_APPROVAL, PostFormat.badge(p))
    }

    @Test
    fun legacyPostWithoutNewFieldsParsesWithDefaults() {
        val chat = chatWith(legacyPost)
        val p = chat.posts.single()
        assertEquals("p1", p.id)
        assertEquals("Started refactor", p.text)
        assertEquals(listOf("https://example.com/pr/1"), p.links)
        assertFalse(p.needsYou)
        assertNull(p.question)
        assertTrue(p.options.isEmpty())
        assertNull(p.needsYouKind)
        assertFalse(p.isApproval)
        assertFalse(p.isQuestion)
        assertNull(PostFormat.badge(p))
        assertEquals(1, TeamParser.feed(chat).size)
    }

    @Test
    fun missingKindDefaultsToQuestionAndNullsAreTolerated() {
        val p = chatWith(
            """{"id":"q2","bot":"coder","doing":"Which DB?","at":1,"needs_you":true,
               "question":"Which DB?","options":null,"needs_you_kind":null,"links":[]}"""
        ).posts.single()
        assertEquals("question", p.needsYouKind)
        assertTrue(p.isQuestion)
        assertTrue(p.options.isEmpty())
        // question equals doing → not shown twice
        assertNull(p.distinctQuestion)
    }

    @Test
    fun explicitFalseAndNullQuestionAreNotNeedsYou() {
        val p = chatWith("""{"id":"x","bot":"coder","doing":"hi","at":1,"needs_you":false,"question":null}""").posts.single()
        assertFalse(p.needsYou)
        assertNull(p.question)
        assertNull(p.needsYouKind)
    }

    @Test
    fun notificationFormattingForQuestion() {
        val p = chatWith(questionPost).posts.single()
        assertEquals("Needs you — coder", PostFormat.notificationTitle(p))
        val text = PostFormat.notificationText(p)
        assertTrue(text, text.contains("Merge now or wait for CI?"))
        assertTrue(text, text.contains("Options: Merge now · Wait for CI"))
    }

    @Test
    fun notificationFormattingForApproval() {
        val p = chatWith(approvalPost).posts.single()
        assertEquals("Approval needed — deployer", PostFormat.notificationTitle(p))
        val text = PostFormat.notificationText(p)
        assertTrue(text, text.contains("Approve production deploy?"))
        assertTrue(text, text.contains("Open in chat to approve."))
        assertFalse(text, text.contains("Options"))
    }

    @Test
    fun notificationFormattingForLegacyPostUnchanged() {
        val p = chatWith(legacyPost).posts.single()
        assertEquals("coder", PostFormat.notificationTitle(p))
        assertEquals("Started refactor", PostFormat.notificationText(p))
    }

    @Test
    fun readAloudSpeaksQuestionClearly() {
        val q = chatWith(questionPost).posts.single()
        assertEquals(
            "coder needs you. Question: Merge now or wait for CI? Options: Merge now, Wait for CI.",
            PostFormat.speech(q),
        )
        val a = chatWith(approvalPost).posts.single()
        assertEquals(
            "Approval needed. deployer is waiting for your approval: Approve production deploy? " +
                "Open the chat on your PC to approve.",
            PostFormat.speech(a),
        )
        val legacy = chatWith(legacyPost).posts.single()
        assertEquals("coder says: Started refactor", PostFormat.speech(legacy))
    }

    @Test
    fun batchSpeechPrioritisesNeedsYou() {
        val posts = chatWith(
            legacyPost,
            """{"id":"p2","bot":"coder","doing":"u2","at":1700000060}""",
            """{"id":"p3","bot":"coder","doing":"u3","at":1700000070}""",
            """{"id":"p4","bot":"coder","doing":"u4","at":1700000080}""",
            questionPost,
        ).posts
        val speech = PostFormat.batchSpeech(posts, max = 3)
        assertTrue(speech, speech.startsWith("coder needs you. Question: Merge now or wait for CI?"))
        assertTrue(speech, speech.contains("coder says: u3."))
        assertTrue(speech, speech.contains("coder says: u4."))
        assertFalse(speech, speech.contains("Started refactor"))
    }
}
