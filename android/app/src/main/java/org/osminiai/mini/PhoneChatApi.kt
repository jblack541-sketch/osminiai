package org.osminiai.mini

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject
import java.net.URLEncoder
import java.util.Base64

private fun enc(segment: String) = URLEncoder.encode(segment, "UTF-8").replace("+", "%20")

/** Unified agent chat & Watch API calls for the paired phone token. */
suspend fun TeamApi.fetchUnifiedAgents(): UnifiedAgentsResponse = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/chat/agents").get().build(), TeamApi.client) {
        it.body?.string().orEmpty()
    }
    PhoneChatParser.parseUnifiedAgents(body)
}

suspend fun TeamApi.fetchBuiltinMessages(agentId: String): BuiltinChatSnapshot = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/chat/builtin/" + enc(agentId) + "/messages").get().build(), TeamApi.client) {
        it.body?.string().orEmpty()
    }
    PhoneChatParser.parseBuiltinSnapshot(body)
}

suspend fun TeamApi.sendBuiltinMessage(
    agentId: String,
    message: String,
    files: List<Picture> = emptyList(),
): BuiltinSendResult = withContext(Dispatchers.IO) {
    require(files.size <= UploadRules.MAX_FILES) { "Choose at most " + UploadRules.MAX_FILES + " files" }
    require(files.sumOf { it.bytes.size.toLong() } <= UploadRules.MAX_BYTES) { "Files are larger than 8 MB" }
    val json = JSONObject().put("message", message)
    if (files.isNotEmpty()) {
        val arr = JSONArray()
        files.forEach {
            arr.put(
                JSONObject()
                    .put("name", it.name)
                    .put("data_base64", Base64.getEncoder().encodeToString(it.bytes))
            )
        }
        json.put("files", arr)
    }
    val body = execute(
        request("/api/phone/chat/builtin/" + enc(agentId) + "/send")
            .post(json.toString().toRequestBody(TeamApi.JSON))
            .build(),
        TeamApi.client,
    ) { it.body?.string().orEmpty() }
    PhoneChatParser.parseSendResult(body, agentId)
}

suspend fun TeamApi.decideBuiltinApproval(
    agentId: String,
    approvalId: String,
    approve: Boolean,
    confirm: String = Confirmations.approval(approve, approvalId),
): JSONObject = withContext(Dispatchers.IO) {
    val json = JSONObject()
        .put("approval_id", approvalId)
        .put("decision", if (approve) "approve" else "deny")
        .put("confirm", confirm)
    val body = execute(
        request("/api/phone/chat/builtin/" + enc(agentId) + "/approve")
            .post(json.toString().toRequestBody(TeamApi.JSON))
            .build(),
        TeamApi.client,
    ) { it.body?.string().orEmpty() }
    JSONObject(body)
}

suspend fun TeamApi.generateMediaFromChoice(payloadJson: String): JSONObject = withContext(Dispatchers.IO) {
    val body = execute(
        request("/api/phone/chat/media/generate")
            .post(payloadJson.toRequestBody(TeamApi.JSON))
            .build(),
        TeamApi.client,
    ) { it.body?.string().orEmpty() }
    JSONObject(body)
}

suspend fun TeamApi.fetchMediaBytes(relativeUrl: String): ByteArray = withContext(Dispatchers.IO) {
    val path = if (relativeUrl.startsWith("/")) relativeUrl else "/" + relativeUrl
    execute(request(path).get().build(), TeamApi.client) { res ->
        res.body?.bytes() ?: ByteArray(0)
    }
}

suspend fun TeamApi.fetchWatch(): List<WatchItem> = withContext(Dispatchers.IO) {
    val body = execute(request("/api/phone/watch").get().build(), TeamApi.client) {
        it.body?.string().orEmpty()
    }
    PhoneChatParser.parseWatch(body)
}