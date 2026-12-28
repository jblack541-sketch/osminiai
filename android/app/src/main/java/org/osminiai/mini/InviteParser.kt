package org.osminiai.mini

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.net.URI
import java.util.Base64

sealed class InviteResult {
    data class Success(val config: PairingConfig) : InviteResult()
    data class Failure(val message: String) : InviteResult()
}

/**
 * Parses OSminiAI phone invites:
 *  - `osmphone1.<base64url(JSON)>` where JSON is `{"v":1,"urls":[...],"token":"..."}`
 *  - the same payload as standard (padded) base64
 *  - plain JSON `{"host":"...","token":"..."}` or `{"urls":[...],"token":"..."}`
 */
object InviteParser {
    const val PREFIX = "osmphone1."

    fun parse(raw: String?): InviteResult {
        val input = raw?.trim().orEmpty()
        if (input.isEmpty()) return InviteResult.Failure("Invite code is empty")

        val json: String = when {
            input.startsWith(PREFIX, ignoreCase = true) ->
                decodeBase64(input.substring(PREFIX.length))
                    ?: return InviteResult.Failure("Invite code is corrupt (bad base64)")
            input.startsWith("{") -> input
            else -> decodeBase64(input)?.takeIf { it.trimStart().startsWith("{") }
                ?: return InviteResult.Failure("Not an OSminiAI invite code — it should start with \"$PREFIX\"")
        }
        return parseJson(json)
    }

    private fun parseJson(json: String): InviteResult {
        val obj = try {
            JSONObject(json)
        } catch (e: JSONException) {
            return InviteResult.Failure("Invite code is corrupt (bad JSON)")
        }
        val token = obj.optString("token", "").trim()
        if (token.isEmpty() || obj.isNull("token")) return InviteResult.Failure("Invite is missing its token")

        val rawUrls = mutableListOf<String>()
        when (val urls = obj.opt("urls")) {
            is JSONArray -> for (i in 0 until urls.length()) urls.optString(i, "").let { rawUrls += it }
            is String -> rawUrls += urls
        }
        for (key in listOf("host", "url")) {
            if (obj.has(key) && !obj.isNull(key)) rawUrls += obj.optString(key, "")
        }
        val urls = rawUrls.mapNotNull { normalizeHost(it) }.distinct()
        if (urls.isEmpty()) return InviteResult.Failure("Invite has no reachable host URL")

        val preferred = preferUrl(urls)
        val id = (obj.opt("id") as? String)?.takeIf { it.isNotBlank() }
        return InviteResult.Success(PairingConfig(preferred, token, urls.filter { it != preferred }, id))
    }

    fun isTailnet(url: String): Boolean {
        val host = hostOf(url)
        return isTailscaleIp(host) || host.endsWith(".ts.net")
    }

    fun preferUrl(urls: List<String>): String = urls.firstOrNull { !isTailnet(it) } ?: urls.first()

    fun isTailscaleIp(host: String): Boolean {
        val parts = host.split('.')
        if (parts.size != 4) return false
        val octets = parts.map { it.toIntOrNull() ?: return false }
        if (octets.any { it !in 0..255 }) return false
        return octets[0] == 100 && octets[1] in 64..127
    }

    /** Normalises `100.1.2.3:7429` / `http://host:7429/` → `http://host:7429`. Null when invalid. */
    fun normalizeHost(raw: String?): String? {
        var s = raw?.trim().orEmpty()
        if (s.isEmpty()) return null
        if (!s.contains("://")) s = "http://$s"
        s = s.trimEnd('/')
        return try {
            val uri = URI(s)
            val scheme = uri.scheme?.lowercase()
            if (scheme != "http" && scheme != "https") return null
            if (uri.host.isNullOrBlank()) return null
            s
        } catch (e: Exception) {
            null
        }
    }

    private fun hostOf(url: String): String =
        runCatching { URI(url).host.orEmpty().lowercase() }.getOrDefault("")

    private fun decodeBase64(data: String): String? {
        val cleaned = data.filterNot { it.isWhitespace() }
            .replace('-', '+').replace('_', '/')
            .trimEnd('=')
        if (cleaned.isEmpty()) return null
        if (cleaned.length % 4 == 1) return null
        val padded = cleaned + "=".repeat((4 - cleaned.length % 4) % 4)
        return try {
            String(Base64.getDecoder().decode(padded), Charsets.UTF_8)
        } catch (e: IllegalArgumentException) {
            null
        }
    }
}
