package org.osminiai.mini

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject

/*
 * Owner-only calls to the PC (`/api/phone/...`). The PC accepts them only with this phone's
 * scoped token and refuses agents with 403. Every decision carries the explicit `confirm`
 * string from [Confirmations], which the UI sends only after the owner confirms in a dialog.
 */

private fun encode(segment: String) = java.net.URLEncoder.encode(segment, "UTF-8").replace("+", "%20")

suspend fun TeamApi.fetchPhoneFiles(): List<PhoneFile> = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/files").get().build(), TeamApi.client) { it.body?.string().orEmpty() }
    OwnerParser.parseFiles(body)
}

/** Sends general files (documents, archives, text, pictures) to [bot]. */
suspend fun TeamApi.uploadFiles(bot: String, text: String, files: List<Picture>): Unit = withContext(Dispatchers.IO) {
    require(files.isNotEmpty() && files.size <= UploadRules.MAX_FILES) { "Choose 1 to ${UploadRules.MAX_FILES} files" }
    require(files.sumOf { it.bytes.size.toLong() } <= UploadRules.MAX_BYTES) { "Files are larger than 8 MB" }
    val array = JSONArray()
    files.forEach {
        array.put(JSONObject().put("name", it.name)
            .put("data", java.util.Base64.getEncoder().encodeToString(it.bytes)))
    }
    val json = JSONObject().put("bot", bot).put("text", text).put("files", array)
    execute(request("/api/phone/files").post(json.toString().toRequestBody(TeamApi.JSON)).build(), TeamApi.client) { res ->
        res.body?.string()
    }
}

/** Downloads one file by id; the PC serves it as an attachment, never as a page. */
suspend fun TeamApi.downloadFile(id: String): ByteArray = fetchFile(id, UploadRules.MAX_BYTES.toLong() + 1024)

suspend fun TeamApi.fetchApprovals(): List<ApprovalItem> = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/approvals").get().build(), TeamApi.client) { it.body?.string().orEmpty() }
    OwnerParser.parseApprovals(body)
}

suspend fun TeamApi.decideApproval(id: String, approve: Boolean, confirm: String = Confirmations.approval(approve, id)): String =
    withContext(Dispatchers.IO) {
        val json = JSONObject().put("decision", if (approve) "approve" else "deny").put("confirm", confirm)
        execute(
            request("/api/phone/approvals/${encode(id)}/decide").post(json.toString().toRequestBody(TeamApi.JSON)).build(),
            TeamApi.client,
        ) { it.body?.string().orEmpty() }
    }

suspend fun TeamApi.fetchAgents(): AgentsOverview = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/agents").get().build(), TeamApi.client) { it.body?.string().orEmpty() }
    OwnerParser.parseAgents(body)
}

suspend fun TeamApi.startAgent(agent: String, task: String, confirm: String = Confirmations.start(agent)): String =
    withContext(Dispatchers.IO) {
        val json = JSONObject().put("agent", agent.trim()).put("task", task.trim()).put("confirm", confirm)
        execute(request("/api/phone/agents/start").post(json.toString().toRequestBody(TeamApi.JSON)).build(), TeamApi.client) {
            it.body?.string().orEmpty()
        }
    }

suspend fun TeamApi.stopAgent(runId: String, confirm: String = Confirmations.stop(runId)): String =
    withContext(Dispatchers.IO) {
        val json = JSONObject().put("confirm", confirm)
        execute(
            request("/api/phone/agents/${encode(runId)}/stop").post(json.toString().toRequestBody(TeamApi.JSON)).build(),
            TeamApi.client,
        ) { it.body?.string().orEmpty() }
    }
