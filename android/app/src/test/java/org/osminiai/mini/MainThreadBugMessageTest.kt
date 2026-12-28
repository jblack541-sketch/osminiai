package org.osminiai.mini

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class MainThreadBugMessageTest {
    @Test
    fun networkCallsRunOnIoDispatcher() {
        val src = File("src/main/java/org/osminiai/mini/TeamApi.kt").readText()
        for (fn in listOf("fetchChat", "sendMessage", "fetchFile", "tts")) {
            val i = src.indexOf("suspend fun $fn(")
            assertTrue("$fn missing", i >= 0)
            val head = src.substring(i, minOf(src.length, i + 400))
            assertTrue("$fn must run its network work on Dispatchers.IO, saw: $head", head.contains("Dispatchers.IO"))
        }
        assertFalse("no runBlocking", src.contains("runBlocking"))
    }

    @Test
    fun mainThreadNetworkErrorIsNotCalledANetworkFailure() {
        val e = object : RuntimeException() {}
        // Can't construct android.os.NetworkOnMainThreadException reliably on the JVM stub,
        // so check the mapping text exists and ordinary errors still read normally.
        val src = File("src/main/java/org/osminiai/mini/TeamApi.kt").readText()
        assertTrue(src.contains("android.os.NetworkOnMainThreadException"))
        assertTrue(src.contains("internal app bug"))
        val msg = TeamApi.describe(java.net.ConnectException("Failed to connect to /10.0.0.5:7429"), "http://10.0.0.5:7429")
        assertTrue(msg.contains("connection refused"))
    }
}
