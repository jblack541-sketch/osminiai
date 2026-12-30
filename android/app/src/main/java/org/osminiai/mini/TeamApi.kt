package org.osminiai.mini

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import okhttp3.Call
import okhttp3.Callback
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Protocol
import okhttp3.Response
import org.json.JSONObject
import java.io.IOException
import java.net.ConnectException
import java.net.SocketTimeoutException
import java.net.Proxy
import java.net.UnknownHostException
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException

class ApiException(val code: Int, message: String, val detail: String? = null) : IOException(message)

/** Every address that was tried, with the error from that address. */
class HostFailures(val failures: List<Pair<String, Throwable>>, val overall: Boolean = false) : IOException(
    (if (overall) "Overall time limit reached. " else "") +
    failures.joinToString("; ") { (h, e) -> h + ": " + (e.message ?: e.javaClass.simpleName) }
)

// Either the network thread starts a POST or fallback retires the attempt.
// A late connection after cancellation must never send a second copy.
internal class AttemptGate {
    private val open = AtomicBoolean(true)
    fun beginPost() = open.compareAndSet(true, false)
    fun allowFallback() = open.compareAndSet(true, false)
}

/** Thin OkHttp client for the OSminiAI team API. */
class TeamApi(private val config: PairingConfig, private val host: String = config.host) {

    private var proxyInfo: JSONObject? = null
    private var gate: AttemptGate? = null

    fun withHost(other: String) = TeamApi(config, other)

    suspend fun fetchChat(): TeamChat = withContext(Dispatchers.IO) {
        val body = execute(request("/api/team/chat").get().build(), client) { it.body?.string().orEmpty() }
        TeamParser.parseChat(body)
    }

    suspend fun sendMessage(
        bot: String, text: String, replyTo: String?, files: List<Picture> = emptyList(),
    ): Unit = withContext(Dispatchers.IO) {
        val json = messageBody(bot, text, replyTo, files)
        execute(request("/api/team/message").post(json.toString().toRequestBody(JSON)).build(), client) { res ->
            // Drain the body on IO so the connection can be reused.
            res.body?.string()
        }
    }

    suspend fun fetchFile(id: String, maxBytes: Long = 20L * 1024 * 1024): ByteArray = withContext(Dispatchers.IO) {
        val path = "/api/team/file/" + java.net.URLEncoder.encode(id, "UTF-8").replace("+", "%20")
        execute(request(path).get().build(), client) { res ->
            val b = res.body ?: throw IOException("Empty file")
            if (b.contentLength() > maxBytes) throw IOException("File too large to preview")
            b.bytes()
        }
    }

    /** `POST /api/team/tts` → WAV bytes, falling back only before transmission. */
    suspend fun tts(text: String): PcTtsResult {
        val req = request("/api/team/tts")
            .post(JSONObject().put("text", text).toString().toRequestBody(JSON))
            .build()
        return withContext(Dispatchers.IO) {
            execute(req, ttsClient) { res ->
                if (res.code != 200) throw ApiException(res.code, "HTTP ${res.code}")
                val type = res.header("Content-Type")
                val bytes = res.body?.bytes() ?: ByteArray(0)
                PcTtsResult.Audio(bytes, type)
            }
        }
    }

    internal fun request(path: String) = Request.Builder()
        .url(host.trimEnd('/') + path)
        .header("Authorization", "Bearer ${config.token}")
        .header("Accept", "application/json")

    // Keep cancellation attached to the call until the entire body has been read.
    internal suspend fun <T> execute(req: Request, base: OkHttpClient, read: (Response) -> T): T =
        suspendCancellableCoroutine { cont ->
            val c = proxyInfo?.let { base.tunnel(it, req.url.host) } ?: base
            val transport = if (req.method == "POST") c.newBuilder()
                .retryOnConnectionFailure(false)
                .followRedirects(false)
                .addNetworkInterceptor { chain ->
                    // OkHttp has acquired a connection and is about to write the request.
                    if (gate?.beginPost() == false) throw IOException("POST attempt already closed")
                    chain.proceed(chain.request())
                }.build() else c
            val call = transport.newCall(req)
            cont.invokeOnCancellation { call.cancel() }
            call.enqueue(object : Callback {
                override fun onFailure(call: Call, e: IOException) {
                    if (cont.isActive) cont.resumeWithException(e)
                }

                override fun onResponse(call: Call, response: Response) {
                    try {
                        response.use {
                            if (!cont.isActive) return
                            if (!it.isSuccessful) {
                                val detail = OwnerParser.errorText(runCatching { it.body?.string() }.getOrNull().orEmpty())
                                throw ApiException(it.code, "HTTP ${it.code}", detail)
                            }
                            cont.resume(read(it))
                        }
                    } catch (e: Exception) {
                        if (cont.isActive) cont.resumeWithException(e)
                    }
                }
            })
        }


    suspend fun <T> withFallback(
        config: PairingConfig,
        store: PairingStore?,
        block: suspend (api: TeamApi, host: String) -> T,
    ): T {
        val failures = mutableListOf<Pair<String, Throwable>>()
        val saved = store?.load()?.takeIf { it.token == config.token } ?: config
        var active: String? = null
        val tried = mutableSetOf<String>()
        var pending: AttemptGate? = null
        var candidates = saved.candidates
        suspend fun attempt(address: String, proxy: JSONObject?, discovered: Boolean): Result<T>? {
            val guard = AttemptGate()
            pending = guard
            val api = TeamApi(saved, address).also { it.gate = guard; it.proxyInfo = proxy }
            val label = if (proxy == null) address else tailLabel(address)
            active = label
            try {
                val result = withTimeoutOrNull(TRY_TIMEOUT_MS) {
                    Result.success(block(api, address))
                } ?: throw SocketTimeoutException("12 s per address")
                if (discovered) clearDiscoveryCache()
                if (store?.load()?.token == saved.token) store.setActiveHost(address)
                return result
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                failures += label to e
                if (!guard.allowFallback()) throw HostFailures(failures)
                pending = null
                active = null
                return null
            }
        }

        val direct = withTimeoutOrNull(20_000L) {
            for (round in 0..1) {
                if (round == 1 && store != null) candidates = saved.merge(discover(store.app, saved))
                for (address in candidates) {
                    if (!tried.add(address)) continue
                    attempt(address, null, round == 1)?.let { return@withTimeoutOrNull it }
                }
            }
            Result.failure<T>(HostFailures(failures))
        }
        if (direct?.isSuccess == true) return direct.getOrThrow()
        if (direct == null) {
            active?.let { failures += it to SocketTimeoutException("overall time limit reached") }
            // Retire even a connection still racing the direct phase deadline.
            if (pending?.allowFallback() == false) throw HostFailures(failures, true)
        }
        val retry = tailCandidates(candidates)
        if (store?.builtInTailnet == true && retry.isNotEmpty()) {
            active = "built-in Tailscale"
            val via = withTimeoutOrNull(10_000L) {
                val proxy = try {
                    Tailnet.proxy(store.app)
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    failures += "built-in Tailscale" to e
                    throw HostFailures(failures)
                }
                for (address in retry) {
                    attempt(address, proxy, false)?.let { return@withTimeoutOrNull it }
                }
                throw HostFailures(failures)
            }
            if (via != null) return via.getOrThrow()
            failures += (active ?: "built-in Tailscale") to SocketTimeoutException("10 s tailnet limit")
            throw HostFailures(failures, true)
        }
        if (failures.isEmpty()) throw IOException("No usable PC address saved or discovered")
        throw HostFailures(failures, direct == null)
    }

    companion object {
        /** Overall cap for one host attempt, including connect, send and read. */
        const val TRY_TIMEOUT_MS = 12_000L

        internal val JSON = "application/json; charset=utf-8".toMediaType()

        val client: OkHttpClient by lazy {
            OkHttpClient.Builder()
                // Talk straight to the PC on the LAN / tailnet; a system HTTP proxy on the
                // phone must not swallow these private-address requests.
                .proxy(Proxy.NO_PROXY)
                .protocols(listOf(Protocol.HTTP_1_1))
                .connectTimeout(3, TimeUnit.SECONDS)
                .callTimeout(TRY_TIMEOUT_MS, TimeUnit.MILLISECONDS)
                .readTimeout(15, TimeUnit.SECONDS)
                .writeTimeout(15, TimeUnit.SECONDS)
                .retryOnConnectionFailure(true)
                .build()
        }

        val ttsClient: OkHttpClient by lazy {
            client.newBuilder()
                .connectTimeout(3, TimeUnit.SECONDS)
                .callTimeout(15, TimeUnit.SECONDS)
                .readTimeout(15, TimeUnit.SECONDS)
                .build()
        }

        /** One address's failure, naming the real cause. */
        fun describeOne(e: Throwable): String = when (e) {
            is ApiException -> when (e.code) {
                401, 403 -> "token rejected (HTTP ${e.code}); re-pair with a fresh invite from the PC (Team → Phone)"
                404 -> "reached it, but the Team API wasn't found (HTTP 404); update OSminiAI on the PC"
                else -> "answered with HTTP ${e.code}"
            }
            is SocketTimeoutException -> "timed out (${e.message ?: "timeout"})"
            is ConnectException -> "connection refused (${e.message ?: "refused"})"
            is UnknownHostException -> "can't look up this address (${e.message ?: "unknown host"})"
            else -> if (e.javaClass.name == "android.os.NetworkOnMainThreadException")
                "internal app bug: the request ran on the phone's main thread (not a network problem)"
            else "${e.javaClass.simpleName}: ${e.message ?: "no details"}"
        }

        /** Human-friendly explanation listing every address tried and its own error. */
        fun describe(e: Throwable, host: String): String {
            if (e is HostFailures) {
                val lines = e.failures.joinToString("\n") { (h, err) -> "• $h: " + describeOne(err) }
                return (if (e.overall) "Overall time limit reached (20 s). " else "") + "Couldn't connect to your PC. Tried:\n" + lines
            }
            return "$host: " + describeOne(e)
        }
    }
}

data class Picture(val name: String, val bytes: ByteArray)

internal fun messageBody(bot: String, text: String, replyTo: String?, files: List<Picture>): JSONObject {
    require(files.size <= MAX_IMAGES && files.sumOf { it.bytes.size.toLong() } <= MAX_BYTES)
    val json = JSONObject().put("bot", bot).put("text", text)
    if (!replyTo.isNullOrBlank()) json.put("reply_to", replyTo)
    if (files.isNotEmpty()) {
        val array = org.json.JSONArray()
        files.forEach {
            array.put(JSONObject().put("name", it.name)
                .put("data", java.util.Base64.getEncoder().encodeToString(it.bytes)))
        }
        json.put("files", array)
    }
    return json
}
