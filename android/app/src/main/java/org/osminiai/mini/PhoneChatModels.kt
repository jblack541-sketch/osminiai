package org.osminiai.mini

import org.json.JSONArray
import org.json.JSONObject

/** One agent in the unified home list — either a built-in OSminiAI agent or a Team-connected bot. */
data class UnifiedAgent(
    val id: String,
    val kind: String,
    val name: String,
    val description: String = "",
    val model: String = "",
    val toolMode: String = "",
    val isPrivate: Boolean = false,
    val busy: Boolean = false,
    val status: String = "ready",
    val needsYou: Boolean = false,
    val lastLine: String = "",
    val updatedAt: Long = 0L,
) {
    val isBuiltin: Boolean get() = kind == KIND_BUILTIN
    val isTeam: Boolean get() = kind == KIND_TEAM
    val initial: String
        get() = name.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "A"

    val statusLabel: String
        get() = when (status) {
            "needs_you" -> "Needs you"
            "working" -> "Working"
            else -> "Ready"
        }

    companion object {
        const val KIND_BUILTIN = "builtin"
        const val KIND_TEAM = "team"
    }
}

data class UnifiedAgentsResponse(
    val agents: List<UnifiedAgent>,
    val phoneControlAllowed: Boolean,
    val privateAgentsHidden: Int,
)

data class MediaItem(
    val name: String,
    val path: String,
    val image: Boolean,
    val video: Boolean,
    val url: String,
)

data class BuiltinMessage(
    val role: String,
    val content: String,
    val mediaItems: List<MediaItem> = emptyList(),
    val mediaJobId: String? = null,
) {
    val isUser: Boolean get() = role == "user"
}

data class BuiltinPendingApproval(
    val id: String,
    val tool: String,
    val summary: String,
    val message: String = "",
)

data class MediaChoiceOption(
    val label: String,
    val note: String = "",
    val paid: Boolean = false,
    val payloadJson: String,
)

data class MediaChoiceCard(
    val category: String,
    val prompt: String,
    val message: String,
    val options: List<MediaChoiceOption>,
)

data class MediaJobInfo(
    val jobId: String,
    val status: String,
    val category: String,
    val modelId: String,
    val error: String? = null,
)

data class BuiltinChatSnapshot(
    val agent: UnifiedAgent,
    val messages: List<BuiltinMessage>,
    val pendingApproval: BuiltinPendingApproval?,
    val gateApprovals: List<ApprovalItem>,
    val mediaChoices: List<MediaChoiceCard>,
    val mediaJobs: List<MediaJobInfo>,
)

data class BuiltinSendResult(
    val reply: String?,
    val status: String?,
    val pendingApproval: BuiltinPendingApproval?,
    val needsPaidApproval: Boolean,
    val needsMediaChoice: Boolean,
    val mediaChoice: MediaChoiceCard?,
    val messages: List<BuiltinMessage>,
)

data class WatchItem(
    val id: String,
    val name: String,
    val kind: String,
    val status: String,
    val currentStep: String,
    val busy: Boolean,
    val needsAttention: Boolean,
    val updatedAt: Long = 0L,
) {
    val initial: String
        get() = name.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "A"
}

object PhoneChatParser {
    fun parseUnifiedAgents(json: String): UnifiedAgentsResponse {
        val root = JSONObject(json)
        val arr = root.optJSONArray("agents") ?: JSONArray()
        val list = buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val id = o.optString("id", "").trim()
                val name = o.optString("name", "").trim()
                if (id.isEmpty() || name.isEmpty()) continue
                add(
                    UnifiedAgent(
                        id = id,
                        kind = o.optString("kind", UnifiedAgent.KIND_BUILTIN),
                        name = name,
                        description = o.optString("description", ""),
                        model = o.optString("model", ""),
                        toolMode = o.optString("tool_mode", ""),
                        isPrivate = o.optBoolean("private", false),
                        busy = o.optBoolean("busy", false),
                        status = o.optString("status", "ready"),
                        needsYou = o.optBoolean("needs_you", false),
                        lastLine = o.optString("last_line", ""),
                        updatedAt = o.optLong("updated_at", 0L),
                    )
                )
            }
        }
        return UnifiedAgentsResponse(
            agents = list,
            phoneControlAllowed = root.optBoolean("phone_control_allowed", false),
            privateAgentsHidden = root.optInt("private_agents_hidden", 0),
        )
    }

    fun parseBuiltinSnapshot(json: String): BuiltinChatSnapshot {
        val root = JSONObject(json)
        val aObj = root.optJSONObject("agent") ?: JSONObject()
        val agent = UnifiedAgent(
            id = aObj.optString("id", ""),
            kind = UnifiedAgent.KIND_BUILTIN,
            name = aObj.optString("name", "Agent"),
            description = aObj.optString("description", ""),
            model = aObj.optString("model", ""),
            toolMode = aObj.optString("tool_mode", ""),
            isPrivate = aObj.optBoolean("private", false),
            busy = aObj.optBoolean("busy", false),
            status = if (aObj.optBoolean("busy", false)) "working" else "ready",
        )
        val messages = parseMessages(root.optJSONArray("messages"))
        val pending = parsePendingApproval(root.optJSONObject("pending_approval"))
        val gateApprovals = parseGateApprovals(root.optJSONArray("pending_gate_approvals"))
        val choices = parseMediaChoices(root.optJSONArray("media_choices"), agent.id)
        val jobs = parseMediaJobs(root.optJSONArray("media_jobs"))
        return BuiltinChatSnapshot(
            agent = agent,
            messages = messages,
            pendingApproval = pending,
            gateApprovals = gateApprovals,
            mediaChoices = choices,
            mediaJobs = jobs,
        )
    }

    fun parseSendResult(json: String, agentId: String): BuiltinSendResult {
        val root = JSONObject(json)
        val needsChoice = root.optBoolean("needs_media_choice", false)
        val choice = if (needsChoice) parseSingleMediaChoice(root, agentId) else null
        return BuiltinSendResult(
            reply = root.optString("reply", "").ifBlank { null },
            status = root.optString("status", "").ifBlank { null },
            pendingApproval = parsePendingApproval(root.optJSONObject("pending_approval")),
            needsPaidApproval = root.optBoolean("needs_paid_approval", false),
            needsMediaChoice = needsChoice,
            mediaChoice = choice,
            messages = parseMessages(root.optJSONArray("messages")),
        )
    }

    fun parseWatch(json: String): List<WatchItem> {
        val root = JSONObject(json)
        val arr = root.optJSONArray("items") ?: JSONArray()
        return buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val id = o.optString("id", "").trim()
                val name = o.optString("name", "").trim()
                if (id.isEmpty() || name.isEmpty()) continue
                add(
                    WatchItem(
                        id = id,
                        name = name,
                        kind = o.optString("kind", UnifiedAgent.KIND_BUILTIN),
                        status = o.optString("status", "ready"),
                        currentStep = o.optString("current_step", "Ready"),
                        busy = o.optBoolean("busy", false),
                        needsAttention = o.optBoolean("needs_attention", false),
                        updatedAt = o.optLong("updated_at", 0L),
                    )
                )
            }
        }
    }

    private fun parseMessages(arr: JSONArray?): List<BuiltinMessage> {
        if (arr == null) return emptyList()
        return buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val role = o.optString("role", "")
                if (role != "user" && role != "assistant") continue
                val content = o.optString("content", "")
                val mediaArr = o.optJSONArray("media_items")
                val media = buildList {
                    if (mediaArr != null) {
                        for (j in 0 until mediaArr.length()) {
                            val m = mediaArr.optJSONObject(j) ?: continue
                            val url = m.optString("url", "")
                            if (url.isBlank()) continue
                            add(
                                MediaItem(
                                    name = m.optString("name", "file"),
                                    path = m.optString("path", ""),
                                    image = m.optBoolean("image", false),
                                    video = m.optBoolean("video", false),
                                    url = url,
                                )
                            )
                        }
                    }
                }
                if (content.isBlank() && media.isEmpty()) continue
                add(
                    BuiltinMessage(
                        role = role,
                        content = content,
                        mediaItems = media,
                        mediaJobId = o.optString("media_job_id", "").ifBlank { null },
                    )
                )
            }
        }
    }

    private fun parsePendingApproval(o: JSONObject?): BuiltinPendingApproval? {
        if (o == null) return null
        val id = o.optString("id", "").trim()
        if (id.isEmpty()) return null
        return BuiltinPendingApproval(
            id = id,
            tool = o.optString("tool", "action"),
            summary = o.optString("summary", ""),
            message = o.optString("message", ""),
        )
    }

    private fun parseGateApprovals(arr: JSONArray?): List<ApprovalItem> {
        if (arr == null || arr.length() == 0) return emptyList()
        val wrapper = JSONObject().put("approvals", arr)
        return OwnerParser.parseApprovals(wrapper.toString())
    }

    private fun parseMediaChoices(arr: JSONArray?, agentId: String): List<MediaChoiceCard> {
        if (arr == null) return emptyList()
        return buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                parseSingleMediaChoice(o, agentId)?.let { add(it) }
            }
        }
    }

    private fun parseSingleMediaChoice(o: JSONObject, agentId: String): MediaChoiceCard? {
        val category = o.optString("category", "image").ifBlank { "image" }
        val prompt = o.optString("prompt", "")
        val msg = o.optString("message", "Choose how to make this $category:")
        val options = mutableListOf<MediaChoiceOption>()

        val workflows = o.optJSONArray("found_workflows")
        if (workflows != null) {
            for (i in 0 until workflows.length()) {
                val w = workflows.optJSONObject(i) ?: continue
                val usable = w.optBoolean("auto_usable", false) || w.optString("format", "") == "ui"
                val kind = w.optString("kind", "image")
                if (!usable || kind != category) continue
                val wfPath = w.optString("path", "")
                val wfName = w.optString("name", "ComfyUI workflow")
                val payload = JSONObject()
                    .put("category", category)
                    .put("prompt", prompt)
                    .put("agent_id", agentId)
                    .put("provider", "comfyui")
                    .put("workflow_path", wfPath)
                options.add(
                    MediaChoiceOption(
                        label = "Use $wfName (free, on your PC)",
                        note = "Runs locally in ComfyUI",
                        paid = false,
                        payloadJson = payload.toString(),
                    )
                )
            }
        }

        val freeProviders = o.optJSONArray("free_providers")
        if (freeProviders != null && freeProviders.length() > 0) {
            val fp = freeProviders.optJSONObject(0)
            val pId = fp?.optString("id", "") ?: ""
            val pName = fp?.optString("name", "Free cloud") ?: "Free cloud"
            val payload = JSONObject()
                .put("category", category)
                .put("prompt", prompt)
                .put("agent_id", agentId)
                .put("provider", pId.ifBlank { "free_cloud" })
            options.add(
                MediaChoiceOption(
                    label = "Use $pName (free)",
                    note = "No charge",
                    paid = false,
                    payloadJson = payload.toString(),
                )
            )
        }

        val paidProviders = o.optJSONArray("paid_providers")
        if (paidProviders != null) {
            for (i in 0 until paidProviders.length()) {
                val pp = paidProviders.optJSONObject(i) ?: continue
                val pId = pp.optString("id", "")
                val pName = pp.optString("name", "Paid cloud")
                val price = pp.optString("price_hint", "Paid service")
                val payload = JSONObject()
                    .put("category", category)
                    .put("prompt", prompt)
                    .put("agent_id", agentId)
                    .put("provider", pId)
                    .put("allow_paid", true)
                options.add(
                    MediaChoiceOption(
                        label = "Use $pName",
                        note = price,
                        paid = true,
                        payloadJson = payload.toString(),
                    )
                )
            }
        }

        return MediaChoiceCard(
            category = category,
            prompt = prompt,
            message = msg,
            options = options,
        )
    }

    private fun parseMediaJobs(arr: JSONArray?): List<MediaJobInfo> {
        if (arr == null) return emptyList()
        return buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val id = o.optString("job_id", "")
                if (id.isBlank()) continue
                add(
                    MediaJobInfo(
                        jobId = id,
                        status = o.optString("status", ""),
                        category = o.optString("category", "image"),
                        modelId = o.optString("model_id", ""),
                        error = o.optString("error", "").ifBlank { null },
                    )
                )
            }
        }
    }
}
