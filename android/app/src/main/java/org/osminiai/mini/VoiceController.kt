package org.osminiai.mini

import kotlinx.coroutines.CancellationException

enum class VoiceSource { PC_KOKORO, ANDROID_TTS, NONE }

sealed class PcTtsResult {
    class Audio(val bytes: ByteArray, val contentType: String?) : PcTtsResult()
    data class Failure(val code: Int?, val reason: String) : PcTtsResult()
}

/** Asks the PC (`POST /api/team/tts`) for Mini's Kokoro voice. */
fun interface PcTtsProvider {
    suspend fun synthesize(text: String): PcTtsResult
}

/** Plays WAV bytes to completion. Throws on playback failure. */
fun interface WavPlayer {
    suspend fun play(wav: ByteArray)
}

/** On-device speech. Returns false when no TTS engine is usable. */
fun interface LocalSpeaker {
    suspend fun speak(text: String): Boolean
}

/** PC voice first, transparent Android TTS fallback. Pure logic: unit tested. */
class VoiceController(
    private val pc: PcTtsProvider,
    private val wavPlayer: WavPlayer,
    private val local: LocalSpeaker,
    private val log: (String) -> Unit = {},
) {
    suspend fun speak(rawText: String): VoiceSource {
        val text = SpeechText.clean(rawText)
        if (text.isBlank()) return VoiceSource.NONE

        val result = try {
            pc.synthesize(text)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            PcTtsResult.Failure(null, e.message ?: e.javaClass.simpleName)
        }
        if (result is PcTtsResult.Audio && isWav(result)) {
            try {
                wavPlayer.play(result.bytes)
                return VoiceSource.PC_KOKORO
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                log("PC audio playback failed: ${e.message}")
            }
        } else if (result is PcTtsResult.Failure) {
            log("PC voice unavailable (${result.code ?: "-"}): ${result.reason}")
        }
        return try {
            if (local.speak(text)) VoiceSource.ANDROID_TTS else VoiceSource.NONE
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            log("Android TTS failed: ${e.message}")
            VoiceSource.NONE
        }
    }

    private fun isWav(audio: PcTtsResult.Audio): Boolean {
        if (audio.bytes.size < 12) return false
        val type = audio.contentType?.lowercase().orEmpty()
        val riff = audio.bytes[0] == 'R'.code.toByte() && audio.bytes[1] == 'I'.code.toByte() &&
            audio.bytes[2] == 'F'.code.toByte() && audio.bytes[3] == 'F'.code.toByte()
        return riff || type.contains("wav")
    }
}

object SpeechText {
    private val url = Regex("""https?://\S+""")
    private val markdown = Regex("""[*_`#>~|]+""")
    private val spaces = Regex("""\s+""")

    fun clean(text: String, max: Int = 1200): String {
        var s = url.replace(text, " link ")
        s = markdown.replace(s, " ")
        s = spaces.replace(s, " ").trim()
        if (s.length > max) s = s.take(max).substringBeforeLast(' ') + "…"
        return s
    }
}
