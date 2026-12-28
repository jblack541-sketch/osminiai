package org.osminiai.mini

import org.junit.Assert.*
import org.junit.Test

class PictureTest {
    @Test fun imageOnlyReply() {
        val body = messageBody("bot", "", "post", listOf(Picture("a.png", byteArrayOf(-1, -2))))
        assertEquals("post", body.getString("reply_to"))
        assertEquals("", body.getString("text"))
        val file = body.getJSONArray("files").getJSONObject(0)
        assertEquals("a.png", file.getString("name"))
        assertEquals("//4=", file.getString("data"))
        assertFalse(messageBody("bot", "hello", null, emptyList()).has("files"))
    }

    @Test(expected = IllegalArgumentException::class)
    fun tooMany() {
        messageBody("bot", "", null, List(5) { Picture("a.png", byteArrayOf(1)) })
    }

    @Test fun messageFilesInBothFeeds() {
        val chat = TeamParser.parseChat("""{"messages":[{"id":"m","bot":"b","files":[
            {"id":"f","name":"p.png","size":34,"image":true}]},{"id":"old","bot":"a"}]}""")
        assertTrue(chat.messages.last().files.isEmpty())
        for (filter in listOf(null, "b")) {
            val item = TeamParser.feed(chat, filter).single { it.id == "m" } as FeedItem.Mine
            assertEquals(Attachment("f", "p.png", 34, true), item.message.files.single())
        }
    }
}
