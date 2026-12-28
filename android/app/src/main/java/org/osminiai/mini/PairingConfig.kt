package org.osminiai.mini

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONArray

/**
 * Where to reach the user's OSminiAI PC and the scoped phone token to use.
 * [host] is the active base URL (e.g. `http://100.101.102.103:7429`), [alternates] are
 * the other URLs advertised by the invite, tried when the active one is unreachable.
 */
data class PairingConfig(
    val host: String,
    val token: String,
    val alternates: List<String> = emptyList(),
    val instanceId: String? = null,
    val worked: Boolean = false,
) {
    val isComplete: Boolean get() = host.isNotBlank() && token.isNotBlank()

    val candidates get() = merge(emptyList())

    fun merge(found: List<PhoneService>): List<String> {
        val discovered = found.filter { instanceId == null || it.id == instanceId }.map { it.url }
        val ordered = (discovered + allUrls).distinct().sortedBy { InviteParser.isTailnet(it) }
        return (listOfNotNull(host.takeIf { worked }) + ordered).distinct().filterNot(::isUnreachableFromPhone)
    }

    /** Every saved URL, including ones that can never be the PC from this phone. */
    val allUrls: List<String> get() = (listOf(host) + alternates).filter { it.isNotBlank() }.distinct()

    companion object {
        /**
         * The PC's invite lists http://127.0.0.1:<port> for use on the PC itself. On the
         * phone that address is the phone, so loopback, link-local and 0.0.0.0 are skipped.
         */
        fun isUnreachableFromPhone(url: String): Boolean {
            val h = runCatching { java.net.URI(url).host }.getOrNull()?.lowercase()?.trim('[', ']') ?: return false
            if (h == "localhost" || h.endsWith(".localhost")) return true
            if (h == "::1" || h == "0:0:0:0:0:0:0:1" || h == "::" || h.startsWith("fe80:")) return true
            val o = h.split('.').map { it.toIntOrNull() ?: return false }
            if (o.size != 4 || o.any { it !in 0..255 }) return false
            return o[0] == 127 || o[0] == 0 || (o[0] == 169 && o[1] == 254)
        }
    }
}

/** Private SharedPreferences store for pairing + user preferences. */
class PairingStore(context: Context) {
    var builtInTailnet: Boolean
        get() = prefs.getBoolean("builtInTailnet", false)
        set(value) = prefs.edit().putBoolean("builtInTailnet", value).apply()
    val app = context.applicationContext
    private val prefs: SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    fun load(): PairingConfig? {
        val host = prefs.getString(KEY_HOST, null).orEmpty()
        val token = prefs.getString(KEY_TOKEN, null).orEmpty()
        if (host.isBlank() || token.isBlank()) return null
        val alts = runCatching {
            val arr = JSONArray(prefs.getString(KEY_ALTERNATES, "[]"))
            List(arr.length()) { arr.optString(it) }.filter { it.isNotBlank() }
        }.getOrDefault(emptyList())
        return PairingConfig(host, token, alts, prefs.getString("instance", null), prefs.getBoolean("worked", false))
    }

    fun save(config: PairingConfig) {
        prefs.edit()
            .putString("instance", config.instanceId)
            .putBoolean("worked", config.worked)
            .putString(KEY_HOST, config.host)
            .putString(KEY_TOKEN, config.token)
            .putString(KEY_ALTERNATES, JSONArray(config.alternates).toString())
            .apply()
        clearDiscoveryCache()
    }

    /** Switch the active host (e.g. after an alternate URL answered) keeping the token. */
    fun setActiveHost(host: String) {
        val current = load() ?: return
        if (current.worked && current.host == host) return
        val alts = (listOf(current.host) + current.alternates).filter { it != host }.distinct()
        save(current.copy(host = host, worked = true, alternates = alts))
    }

    fun clear() {
        prefs.edit().remove("instance").remove("worked").remove(KEY_HOST).remove(KEY_TOKEN).remove(KEY_ALTERNATES).apply()
        clearDiscoveryCache()
    }

    var autoRead: Boolean
        get() = prefs.getBoolean(KEY_AUTO_READ, false)
        set(value) = prefs.edit().putBoolean(KEY_AUTO_READ, value).apply()

    var bubbleOnRight: Boolean
        get() = prefs.getBoolean(KEY_BUBBLE_RIGHT, true)
        set(value) = prefs.edit().putBoolean(KEY_BUBBLE_RIGHT, value).apply()

    var bubbleY: Int
        get() = prefs.getInt(KEY_BUBBLE_Y, -1)
        set(value) = prefs.edit().putInt(KEY_BUBBLE_Y, value).apply()

    var lastVoiceSource: String?
        get() = prefs.getString(KEY_VOICE_SOURCE, null)
        set(value) = prefs.edit().putString(KEY_VOICE_SOURCE, value).apply()

    private companion object {
        const val PREFS = "mini_pairing"
        const val KEY_HOST = "host"
        const val KEY_TOKEN = "token"
        const val KEY_ALTERNATES = "alternates"
        const val KEY_AUTO_READ = "auto_read"
        const val KEY_BUBBLE_RIGHT = "bubble_right"
        const val KEY_BUBBLE_Y = "bubble_y"
        const val KEY_VOICE_SOURCE = "voice_source"
    }
}
