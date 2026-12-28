package org.osminiai.mini

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.net.SocketTimeoutException

class VoiceFallbackTest {
    private val wav = byteArrayOf('R'.code.toByte(), 'I'.code.toByte(), 'F'.code.toByte(), 'F'.code.toByte()) + ByteArray(40)

    private class Recorder {
        val pcRequests = mutableListOf<String>()
        var played: ByteArray? = null
        val spoken = mutableListOf<String>()
    }

    private fun controller(
        r: Recorder,
        pc: suspend (String) -> PcTtsResult,
        playFails: Boolean = false,
        localOk: Boolean = true,
    ) = VoiceController(
        pc = PcTtsProvider { text -> r.pcRequests += text; pc(text) },
        wavPlayer = WavPlayer { bytes -> if (playFails) throw IllegalStateException("boom"); r.played = bytes },
        local = LocalSpeaker { text -> r.spoken += text; localOk },
    )

    @Test
    fun usesPcWavWhenProviderReturnsAudio() = runTest {
        val r = Recorder()
        val src = controller(r, { PcTtsResult.Audio(wav, "audio/wav") }).speak("Hello there")
        assertEquals(VoiceSource.PC_KOKORO, src)
        assertArrayEquals(wav, r.played)
        assertTrue(r.spoken.isEmpty())
        assertEquals(listOf("Hello there"), r.pcRequests)
    }

    @Test
    fun acceptsRiffAudioEvenWithGenericContentType() = runTest {
        val r = Recorder()
        assertEquals(VoiceSource.PC_KOKORO, controller(r, { PcTtsResult.Audio(wav, "application/octet-stream") }).speak("hi"))
    }

    @Test
    fun fallsBackToAndroidTtsOn503() = runTest {
        val r = Recorder()
        val src = controller(r, { PcTtsResult.Failure(503, "Kokoro unavailable") }).speak("Build finished")
        assertEquals(VoiceSource.ANDROID_TTS, src)
        assertNull(r.played)
        assertEquals(listOf("Build finished"), r.spoken)
    }

    @Test
    fun fallsBackOn404FromOlderHost() = runTest {
        val r = Recorder()
        assertEquals(VoiceSource.ANDROID_TTS, controller(r, { PcTtsResult.Failure(404, "Not found") }).speak("x"))
    }

    @Test
    fun fallsBackWhenPcUnreachableOrTimesOut() = runTest {
        val r = Recorder()
        val src = controller(r, { throw SocketTimeoutException("timeout") }).speak("Are you there")
        assertEquals(VoiceSource.ANDROID_TTS, src)
        assertEquals(listOf("Are you there"), r.spoken)
    }

    @Test
    fun fallsBackWhenPcReturnsNonAudio() = runTest {
        val r = Recorder()
        val html = "<html>oops</html>".toByteArray()
        assertEquals(VoiceSource.ANDROID_TTS, controller(r, { PcTtsResult.Audio(html, "text/html") }).speak("x"))
        assertNull(r.played)
    }

    @Test
    fun fallsBackWhenWavPlaybackFails() = runTest {
        val r = Recorder()
        val src = controller(r, { PcTtsResult.Audio(wav, "audio/wav") }, playFails = true).speak("x")
        assertEquals(VoiceSource.ANDROID_TTS, src)
        assertEquals(1, r.spoken.size)
    }

    @Test
    fun reportsNoneWhenEverythingFails() = runTest {
        val r = Recorder()
        assertEquals(VoiceSource.NONE, controller(r, { PcTtsResult.Failure(503, "x") }, localOk = false).speak("x"))
    }

    @Test
    fun blankTextSpeaksNothing() = runTest {
        val r = Recorder()
        assertEquals(VoiceSource.NONE, controller(r, { PcTtsResult.Audio(wav, "audio/wav") }).speak("   "))
        assertTrue(r.pcRequests.isEmpty())
    }

    @Test
    fun cancellationIsNotSwallowedAsFallback() = runTest {
        val r = Recorder()
        try {
            controller(r, { throw CancellationException("stopped") }).speak("x")
            fail("expected cancellation")
        } catch (e: CancellationException) {
            assertTrue(r.spoken.isEmpty())
        }
    }

    @Test
    fun speechTextStripsUrlsAndMarkdown() {
        assertEquals("Check link now", SpeechText.clean("**Check** https://x.y/z now"))
        assertTrue(SpeechText.clean("word ".repeat(1000)).length <= 1201)
    }
}
