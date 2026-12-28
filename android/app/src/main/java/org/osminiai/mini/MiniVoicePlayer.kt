package org.osminiai.mini

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.MediaPlayer
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import android.util.Log
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import java.io.File
import java.util.Locale
import java.util.UUID
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

/**
 * Mini's voice: PC Kokoro WAV via `POST /api/team/tts`, falling back to Android TextToSpeech
 * (British English preferred). App-wide singleton so the bubble and chat share one speaker.
 */
@SuppressLint("StaticFieldLeak") // holds the application context only
object MiniVoicePlayer {
    private const val TAG = "MiniVoice"
    private lateinit var app: Context
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var job: Job? = null
    private var mediaPlayer: MediaPlayer? = null
    private var tts: TextToSpeech? = null
    private var ttsReady: CompletableDeferred<Boolean>? = null
    private var focusRequest: AudioFocusRequest? = null

    private val _speaking = MutableStateFlow(false)
    val speaking: StateFlow<Boolean> = _speaking
    private val _lastSource = MutableStateFlow<VoiceSource?>(null)
    val lastSource: StateFlow<VoiceSource?> = _lastSource

    fun init(context: Context) {
        if (::app.isInitialized) return
        app = context.applicationContext
        _lastSource.value = PairingStore(app).lastVoiceSource?.let { runCatching { VoiceSource.valueOf(it) }.getOrNull() }
    }

    /** Speak [text] now, interrupting anything already playing. */
    fun speak(text: String, onDone: ((VoiceSource) -> Unit)? = null) {
        stop()
        job = scope.launch {
            val self = coroutineContext[Job]
            _speaking.value = true
            requestFocus()
            try {
                val source = controller().speak(text)
                if (source != VoiceSource.NONE) {
                    _lastSource.value = source
                    PairingStore(app).lastVoiceSource = source.name
                }
                onDone?.invoke(source)
            } finally {
                // A newer speak() may already own the player/focus; only the current job cleans up.
                if (job === self) {
                    releasePlayer()
                    abandonFocus()
                    _speaking.value = false
                    job = null
                }
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        releasePlayer()
        tts?.stop()
        abandonFocus()
        _speaking.value = false
    }

    private fun controller(): VoiceController {
        val config = PairingStore(app).load()
        return VoiceController(
            pc = PcTtsProvider { text ->
                if (config == null) PcTtsResult.Failure(null, "Not paired") else TeamApi(config).withFallback(config, PairingStore(app)) { api, _ -> api.tts(text) }
            },
            wavPlayer = WavPlayer { bytes -> playWav(bytes) },
            local = LocalSpeaker { text -> speakLocally(text) },
            log = { Log.i(TAG, it) },
        )
    }

    private suspend fun playWav(bytes: ByteArray) {
        val file = withContext(Dispatchers.IO) {
            File(app.cacheDir, "voice").apply { mkdirs() }.listFiles()?.forEach { it.delete() }
            File(File(app.cacheDir, "voice"), "mini-${UUID.randomUUID()}.wav").apply { writeBytes(bytes) }
        }
        try {
            suspendCancellableCoroutine { cont ->
                val mp = MediaPlayer()
                mediaPlayer = mp
                cont.invokeOnCancellation { releasePlayer() }
                try {
                    mp.setAudioAttributes(speechAttributes())
                    mp.setDataSource(file.absolutePath)
                    mp.setOnPreparedListener { it.start() }
                    mp.setOnCompletionListener { if (cont.isActive) cont.resume(Unit) }
                    mp.setOnErrorListener { _, what, extra ->
                        if (cont.isActive) cont.resumeWithException(IllegalStateException("MediaPlayer error $what/$extra"))
                        true
                    }
                    mp.prepareAsync()
                } catch (e: Exception) {
                    if (cont.isActive) cont.resumeWithException(e)
                }
            }
        } finally {
            withContext(Dispatchers.IO + kotlinx.coroutines.NonCancellable) { file.delete() }
        }
    }

    private fun releasePlayer() {
        mediaPlayer?.let { runCatching { it.stop() }; runCatching { it.release() } }
        mediaPlayer = null
    }

    private suspend fun ensureTts(): TextToSpeech? {
        val pending = ttsReady ?: CompletableDeferred<Boolean>().also { deferred ->
            ttsReady = deferred
            tts = TextToSpeech(app) { status -> deferred.complete(status == TextToSpeech.SUCCESS) }
        }
        val ok = withTimeoutOrNull(8000) { pending.await() } ?: false
        if (!ok) {
            tts?.shutdown(); tts = null; ttsReady = null
            return null
        }
        val engine = tts ?: return null
        val uk = engine.isLanguageAvailable(Locale.UK)
        val locale = if (uk >= TextToSpeech.LANG_AVAILABLE) Locale.UK else Locale.getDefault()
        engine.setLanguage(locale)
        runCatching {
            engine.voices
                ?.filter { it.locale == locale && !it.isNetworkConnectionRequired }
                ?.minByOrNull { it.latency }
                ?.let { engine.voice = it }
        }
        engine.setAudioAttributes(speechAttributes())
        engine.setSpeechRate(1.0f)
        engine.setPitch(1.08f)
        return engine
    }

    private suspend fun speakLocally(text: String): Boolean {
        val engine = ensureTts() ?: return false
        val id = UUID.randomUUID().toString()
        return suspendCancellableCoroutine { cont ->
            cont.invokeOnCancellation { engine.stop() }
            engine.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
                override fun onStart(utteranceId: String?) {}
                override fun onDone(utteranceId: String?) {
                    if (utteranceId == id && cont.isActive) cont.resume(true)
                }
                override fun onStop(utteranceId: String?, interrupted: Boolean) {
                    if (utteranceId == id && cont.isActive) cont.resume(true)
                }
                @Deprecated("Deprecated in Java")
                override fun onError(utteranceId: String?) {
                    if (utteranceId == id && cont.isActive) cont.resume(false)
                }
                override fun onError(utteranceId: String?, errorCode: Int) {
                    if (utteranceId == id && cont.isActive) cont.resume(false)
                }
            })
            val r = engine.speak(text, TextToSpeech.QUEUE_FLUSH, null, id)
            if (r != TextToSpeech.SUCCESS && cont.isActive) cont.resume(false)
        }
    }

    private fun speechAttributes(): AudioAttributes = AudioAttributes.Builder()
        .setUsage(AudioAttributes.USAGE_ASSISTANT)
        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
        .build()

    private fun requestFocus() {
        val am = app.getSystemService(AudioManager::class.java) ?: return
        val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_MAY_DUCK)
            .setAudioAttributes(speechAttributes())
            .build()
        focusRequest = req
        am.requestAudioFocus(req)
    }

    private fun abandonFocus() {
        val am = app.getSystemService(AudioManager::class.java) ?: return
        focusRequest?.let { am.abandonAudioFocusRequest(it) }
        focusRequest = null
    }
}
