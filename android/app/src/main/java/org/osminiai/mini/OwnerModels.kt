package org.osminiai.mini

import org.json.JSONArray
import org.json.JSONObject

/** A general file (PDF, text, zip, document, picture...) in the Team history. */
data class PhoneFile(
    val id: String,
    val name: String,
    val size: Long,
    val mime: String,
    val at: Long,
    /** `"phone"` when this phone sent it, `"agent"` when a bot posted it. */
    val from: String,
    val bot: String,
    val image: Boolean,
)

/** One thing waiting for the owner. [paid] items spend real money and carry spend-guard details. */
data class ApprovalItem(
    val id: String,
    val source: String,
    val kind: String,
    val summary: String,
    val session: String?,
    val detail: String?,
    val paid: Boolean,
    val estimatedCostUsd: Double?,
    val monthlyLimitUsd: Double?,
    /** The PC already knows this job would pass the monthly limit; approving will be refused. */
    val overLimit: Boolean,
    val warning: String?,
)

data class AgentLauncher(val name: String, val launchable: Boolean, val note: String)

data class AgentRun(val id: String, val agent: String, val task: String, val status: String, val started: Long) {
    val running: Boolean get() = status == "running"
}

data class AgentsOverview(
    val launchers: List<AgentLauncher>,
    val runs: List<AgentRun>,
    val reporters: List<String>,
)

/**
 * The explicit confirmation strings the PC requires. They are sent only after the owner
 * taps the confirm button in a dialog; the PC answers 428 without them.
 */
object Confirmations {
    fun approval(approve: Boolean, id: String) = (if (approve) "approve" else "deny") + ":" + id
    fun start(agent: String) = "start:" + agent.trim()
    fun stop(runId: String) = "stop:$runId"
}

/** Mirrors the PC's upload checks so obviously refused files never leave the phone. */
object UploadRules {
    /** 8 MiB total per upload, the same cap the PC applies. */
    const val MAX_BYTES = 8 * 1024 * 1024
    const val MAX_FILES = 4

    private val blocked = setOf(
        "exe", "dll", "bat", "cmd", "com", "msi", "msp", "msu", "scr", "ps1", "psm1", "psd1",
        "vbs", "vbe", "wsf", "wsh", "hta", "pif", "cpl", "lnk", "reg", "jar", "apk", "app", "sh",
        "bash", "zsh", "fish", "ksh", "csh", "command", "so", "dylib", "pkg", "dmg", "deb", "rpm",
        "appimage", "msc", "jse", "js", "mjs", "cjs", "py", "pyw", "desktop", "iso", "cab", "ocx",
        "sys", "drv", "wasm",
    )

    fun extension(name: String): String = name.substringAfterLast('.', "").lowercase()

    /** Returns a reason the PC would refuse this file, or null when it looks fine. */
    fun problem(name: String, size: Long): String? = when {
        size <= 0L -> "$name is empty"
        size > MAX_BYTES -> "$name is larger than 8 MB"
        extension(name) in blocked -> "Programs and scripts (.${extension(name)}) can't be sent"
        else -> null
    }

    /** A plain local file name: no folders, no odd characters, never empty. */
    fun safeLocalName(name: String): String {
        val base = name.substringAfterLast('/').substringAfterLast('\\')
        val cleaned = base.filter { it.isLetterOrDigit() || it in "._- " }.take(100).trim('.', ' ')
        return cleaned.ifEmpty { "download.bin" }
    }

    /** Reads at most [limit] bytes, failing instead of buffering a huge file. */
    fun readLimited(input: java.io.InputStream, limit: Int = MAX_BYTES): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val buffer = ByteArray(16 * 1024)
        while (true) {
            val n = input.read(buffer)
            if (n < 0) break
            out.write(buffer, 0, n)
            if (out.size() > limit) throw java.io.IOException("File is larger than 8 MB")
        }
        return out.toByteArray()
    }
}

object OwnerParser {
    /** The PC's `{"ok":false,"error":"..."}` text, or the raw body when it is not JSON. */
    fun errorText(body: String): String? {
        if (body.isBlank()) return null
        return runCatching { JSONObject(body).optString("error", "").ifBlank { null } }.getOrNull()
            ?: body.take(200)
    }

    /** The most useful message for a failed owner call, looking through address fallbacks. */
    fun message(e: Throwable): String {
        val api = when (e) {
            is ApiException -> e
            is HostFailures -> e.failures.map { it.second }.filterIsInstance<ApiException>()
                .firstOrNull { it.detail != null } ?: e.failures.map { it.second }.filterIsInstance<ApiException>().firstOrNull()
            else -> null
        }
        if (api != null) {
            return when (api.code) {
                403 -> api.detail ?: "Refused: only the paired phone can do this"
                428 -> "The PC needs an explicit confirmation. Try again and tap Confirm."
                else -> api.detail ?: "HTTP ${api.code}"
            }
        }
        return TeamApi.describeOne(e)
    }

    fun parseFiles(json: String): List<PhoneFile> =
        JSONObject(json).optJSONArray("files").objects().map {
            PhoneFile(
                id = it.optString("id", ""),
                name = it.optString("name", "file"),
                size = it.optLong("size", 0L),
                mime = it.optString("mime", "application/octet-stream"),
                at = it.optLong("at", 0L),
                from = it.optString("from", ""),
                bot = it.optString("bot", ""),
                image = it.optBoolean("image", false),
            )
        }.filter { it.id.isNotBlank() }

    fun parseApprovals(json: String): List<ApprovalItem> =
        JSONObject(json).optJSONArray("approvals").objects().map {
            val detail = it.opt("detail")?.takeIf { d -> d != JSONObject.NULL }?.toString()?.takeIf { d -> d != "{}" }
            ApprovalItem(
                id = it.optString("id", ""),
                source = it.optString("source", "gate"),
                kind = it.optString("kind", ""),
                summary = it.optString("summary", ""),
                session = it.optString("session", "").ifBlank { null },
                detail = detail,
                paid = it.optBoolean("paid", false),
                estimatedCostUsd = if (it.has("estimated_cost_usd")) it.optDouble("estimated_cost_usd") else null,
                monthlyLimitUsd = if (it.has("monthly_limit_usd")) it.optDouble("monthly_limit_usd") else null,
                overLimit = it.optBoolean("over_limit", false),
                warning = it.optString("warning", "").ifBlank { null },
            )
        }.filter { it.id.isNotBlank() }

    fun parseAgents(json: String): AgentsOverview {
        val root = JSONObject(json)
        return AgentsOverview(
            launchers = root.optJSONArray("launchers").objects().map {
                AgentLauncher(it.optString("name", ""), it.optBoolean("launchable", false), it.optString("note", ""))
            }.filter { it.name.isNotBlank() },
            runs = root.optJSONArray("runs").objects().map {
                AgentRun(
                    id = it.optString("id", ""),
                    agent = it.optString("agent", ""),
                    task = it.optString("task", ""),
                    status = it.optString("status", ""),
                    started = it.optLong("started", 0L),
                )
            }.filter { it.id.isNotBlank() },
            reporters = root.optJSONArray("reporters").objects()
                .map { it.optString("agent", "") }.filter { it.isNotBlank() },
        )
    }

    private fun JSONArray?.objects(): List<JSONObject> =
        if (this == null) emptyList() else List(length()) { optJSONObject(it) }.filterNotNull()
}
