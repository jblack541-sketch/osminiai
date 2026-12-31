package org.osminiai.mini

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.util.LruCache
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Description
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import androidx.compose.runtime.withFrameNanos
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private object MediaBitmapCache {
    private val cache = object : LruCache<String, Bitmap>(20 * 1024) {
        override fun sizeOf(key: String, value: Bitmap): Int = (value.byteCount / 1024).coerceAtLeast(1)
    }
    fun get(key: String): Bitmap? = cache.get(key)
    fun put(key: String, bmp: Bitmap) { cache.put(key, bmp) }
}

private suspend fun <T> onMainThread(block: suspend () -> T): T =
    withContext(Dispatchers.Main.immediate) { block() }

private suspend fun <T> phoneCall(config: PairingConfig, store: PairingStore, block: suspend (TeamApi) -> T): T =
    onMainThread { TeamApi(config).withFallback(config, store) { api, _ -> block(api) } }

private data class PendingConfirm(
    val title: String,
    val body: String,
    val confirmLabel: String,
    val action: suspend () -> Unit,
)

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun UnifiedChatScreen(
    initialAgentId: String?,
    initialAgentKind: String?,
    initialAgentName: String?,
    onBack: () -> Unit,
) {
    val context = LocalContext.current
    val store = remember { PairingStore(context) }
    val config = remember { store.load() }
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()

    var agents by remember { mutableStateOf<List<UnifiedAgent>>(emptyList()) }
    var selectedAgent by remember {
        mutableStateOf(
            if (!initialAgentId.isNullOrBlank()) {
                UnifiedAgent(
                    id = initialAgentId,
                    kind = initialAgentKind ?: UnifiedAgent.KIND_BUILTIN,
                    name = initialAgentName ?: initialAgentId,
                )
            } else null
        )
    }
    var builtinSnapshot by remember { mutableStateOf<BuiltinChatSnapshot?>(null) }
    var teamChat by remember { mutableStateOf(MiniState.latestChat.value ?: TeamChat.EMPTY) }
    var extraChoice by remember { mutableStateOf<MediaChoiceCard?>(null) }
    var input by remember { mutableStateOf("") }
    var attached by remember { mutableStateOf<List<Picture>>(emptyList()) }
    var sending by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var showSwitcher by remember { mutableStateOf(false) }
    var showPlusMenu by remember { mutableStateOf(false) }
    var confirmDialog by remember { mutableStateOf<PendingConfirm?>(null) }
    var listening by remember { mutableStateOf(false) }
    val speaking by MiniVoicePlayer.speaking.collectAsState()

    // Speech recognizer for hands-free voice input
    var recognizer by remember { mutableStateOf<SpeechRecognizer?>(null) }
    DisposableEffect(Unit) {
        onDispose {
            runCatching { recognizer?.destroy() }
        }
    }

    fun startVoiceInput() {
        if (!SpeechRecognizer.isRecognitionAvailable(context)) {
            Toast.makeText(context, "Voice input is not available on this device", Toast.LENGTH_SHORT).show()
            return
        }
        val sr = recognizer ?: SpeechRecognizer.createSpeechRecognizer(context).also { recognizer = it }
        sr.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) { listening = true }
            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(rmsdB: Float) {}
            override fun onBufferReceived(buffer: ByteArray?) {}
            override fun onEndOfSpeech() { listening = false }
            override fun onError(err: Int) { listening = false }
            override fun onResults(results: Bundle?) {
                listening = false
                val heard = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
                if (heard.isNotBlank()) input = if (input.isBlank()) heard else "$input $heard"
            }
            override fun onPartialResults(partialResults: Bundle?) {}
            override fun onEvent(eventType: Int, params: Bundle?) {}
        })
        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
        }
        sr.startListening(intent)
    }

    val micPermission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) startVoiceInput()
    }

    // Photo picker (ACTION_OPEN_DOCUMENT with image/* so both real phones and emulator tests work)
    val photoPicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            try {
                val pic = withContext(Dispatchers.IO) { readDocument(context.contentResolver, uri) }
                val problem = UploadRules.problem(pic.name, pic.bytes.size.toLong())
                if (problem != null) {
                    error = problem
                } else if (attached.size >= UploadRules.MAX_FILES) {
                    error = "You can attach up to ${UploadRules.MAX_FILES} files."
                } else {
                    attached = attached + pic
                    error = null
                }
            } catch (e: Exception) {
                error = e.message ?: "Could not read photo"
            }
        }
    }

    // General file picker
    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            try {
                val doc = withContext(Dispatchers.IO) { readDocument(context.contentResolver, uri) }
                val problem = UploadRules.problem(doc.name, doc.bytes.size.toLong())
                if (problem != null) {
                    error = problem
                } else if (attached.size >= UploadRules.MAX_FILES) {
                    error = "You can attach up to ${UploadRules.MAX_FILES} files."
                } else {
                    attached = attached + doc
                    error = null
                }
            } catch (e: Exception) {
                error = e.message ?: "Could not read file"
            }
        }
    }

    suspend fun refreshAll() {
        val cfg = config ?: return
        try {
            val unified = phoneCall(cfg, store) { it.fetchUnifiedAgents() }
            agents = unified.agents
            if (selectedAgent == null && unified.agents.isNotEmpty()) {
                selectedAgent = unified.agents.first()
            } else if (selectedAgent != null) {
                unified.agents.find { it.id == selectedAgent!!.id && it.kind == selectedAgent!!.kind }?.let {
                    selectedAgent = it
                }
            }
            val active = selectedAgent ?: return
            if (active.isBuiltin) {
                builtinSnapshot = phoneCall(cfg, store) { it.fetchBuiltinMessages(active.id) }
            } else {
                val tc = phoneCall(cfg, store) { it.fetchChat() }
                teamChat = tc
                MiniState.latestChat.value = tc
            }
            MiniState.connection.value = Connection.CONNECTED
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = OwnerParser.message(e)
        }
    }

    LaunchedEffect(selectedAgent?.id, selectedAgent?.kind) {
        extraChoice = null
        while (true) {
            refreshAll()
            delay(3000)
        }
    }

    fun sendMessage(overrideText: String? = null) {
        val cfg = config ?: return
        val active = selectedAgent ?: return
        val text = (overrideText ?: input).trim()
        val filesToSend = attached
        if (text.isEmpty() && filesToSend.isEmpty()) return
        if (sending) return
        sending = true
        error = null
        scope.launch {
            try {
                if (active.isBuiltin) {
                    val res = phoneCall(cfg, store) { it.sendBuiltinMessage(active.id, text, filesToSend) }
                    if (overrideText == null) input = ""
                    attached = emptyList()
                    if (res.needsMediaChoice && res.mediaChoice != null) {
                        extraChoice = res.mediaChoice
                    }
                    if (store.autoRead && !res.reply.isNullOrBlank()) {
                        MiniVoicePlayer.speak(res.reply)
                    }
                    refreshAll()
                } else {
                    if (filesToSend.isNotEmpty()) {
                        phoneCall(cfg, store) { it.uploadFiles(active.id, text, filesToSend) }
                    } else {
                        phoneCall(cfg, store) { it.sendMessage(active.id, text, replyTo = null) }
                    }
                    if (overrideText == null) input = ""
                    attached = emptyList()
                    refreshAll()
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = OwnerParser.message(e)
            } finally {
                sending = false
            }
        }
    }

    // Follow new content only. Watching layout itself made every manual scroll
    // jump back to the bottom and could scroll during layout.
    val chatContentKey = listOf<Any?>(
        selectedAgent?.id,
        selectedAgent?.kind,
        builtinSnapshot?.let {
            listOf<Any?>(
                it.messages.size,
                it.messages.lastOrNull(),
                it.pendingApproval?.id,
                it.gateApprovals.map { approval -> approval.id },
                it.mediaChoices,
                it.mediaJobs,
            )
        },
        if (selectedAgent?.isTeam == true) teamChat else null,
        extraChoice,
        sending,
        error,
    )
    LaunchedEffect(chatContentKey) {
        // Wait until the new content and any approval panel have been laid out.
        withFrameNanos { }
        withFrameNanos { }
        val count = listState.layoutInfo.totalItemsCount
        if (count > 0) {
            listState.scrollToItem(count - 1)
            withFrameNanos { }
            var attempts = 0
            while (listState.canScrollForward && attempts < 5) {
                val info = listState.layoutInfo
                val viewport = (info.viewportEndOffset - info.viewportStartOffset).coerceAtLeast(1)
                listState.scrollBy(viewport.toFloat() * 2f)
                withFrameNanos { }
                attempts++
            }
        }
    }
    val active = selectedAgent
    val activeName = active?.name ?: "Mini"
    val activeStatus = active?.status ?: "ready"

    Column(
        Modifier
            .fillMaxSize()
            .background(MiniColors.Background)
            .statusBarsPadding()
            .navigationBarsPadding()
            .imePadding()
    ) {
        // Compact Grok Bot-style Header with Agent Switcher
        Surface(color = MiniColors.Surface, tonalElevation = 0.dp) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 6.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(onClick = onBack) {
                    Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back", tint = MiniColors.Text)
                }
                Row(
                    Modifier
                        .weight(1f)
                        .clip(RoundedCornerShape(12.dp))
                        .clickable { showSwitcher = true }
                        .testTag("agent_switcher_button")
                        .padding(horizontal = 6.dp, vertical = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    AgentAvatar(name = activeName, status = activeStatus, size = 34.dp)
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Text(
                                activeName,
                                color = MiniColors.Text,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 15.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            Icon(
                                Icons.Filled.ExpandMore,
                                contentDescription = "Switch agent",
                                tint = MiniColors.Muted,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                        Text(
                            if (active?.isTeam == true) "Connected bot · ${active.statusLabel}"
                            else "${active?.statusLabel ?: "Ready"}${if (active?.isPrivate == true) " · Private" else ""}",
                            color = MiniColors.Muted,
                            fontSize = 11.sp,
                            maxLines = 1,
                        )
                    }
                }
                if (speaking) {
                    IconButton(onClick = { MiniVoicePlayer.stop() }) {
                        Icon(Icons.Filled.Stop, contentDescription = "Stop speaking", tint = MiniColors.Amber)
                    }
                }
                IconButton(onClick = { scope.launch { refreshAll() } }) {
                    Icon(Icons.Filled.Refresh, contentDescription = "Refresh", tint = MiniColors.Muted)
                }
                IconButton(onClick = {
                    context.startActivity(Intent(context, OwnerActivity::class.java))
                }) {
                    Icon(Icons.Filled.Settings, contentDescription = "Tools", tint = MiniColors.Muted)
                }
            }
        }
        HorizontalDivider(color = MiniColors.Outline.copy(alpha = 0.5f), thickness = 0.5.dp)

        if (error != null) {
            Surface(color = MiniColors.Bad.copy(alpha = 0.16f), modifier = Modifier.fillMaxWidth()) {
                Row(Modifier.padding(horizontal = 12.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(error!!, color = MiniColors.Bad, fontSize = 12.sp, modifier = Modifier.weight(1f))
                    IconButton(onClick = { error = null }, modifier = Modifier.size(24.dp)) {
                        Icon(Icons.Filled.Close, contentDescription = "Dismiss", tint = MiniColors.Bad, modifier = Modifier.size(16.dp))
                    }
                }
            }
        }

        // Message Thread
        LazyColumn(
            state = listState,
            modifier = Modifier.weight(1f).fillMaxWidth().testTag("chat_messages"),
            contentPadding = PaddingValues(horizontal = 12.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (active?.isBuiltin == true) {
                val snap = builtinSnapshot
                val msgs = snap?.messages.orEmpty()
                if (msgs.isEmpty() && !sending) {
                    item {
                        EmptyChatHint(activeName, active.description.ifBlank { "Ask a question, send a photo, or ask to make an image." })
                    }
                }
                items(msgs) { msg ->
                    BuiltinMessageBubble(msg = msg, agentName = activeName, config = config, store = store)
                }
                // Running media job indicator
                val activeJob = snap?.mediaJobs?.firstOrNull { it.status == "running" || it.status == "queued" }
                if (activeJob != null) {
                    item {
                        Surface(
                            color = MiniColors.SurfaceHigh,
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                                CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp, color = MiniColors.Purple)
                                Spacer(Modifier.width(10.dp))
                                Text("Making your ${activeJob.category}…", color = MiniColors.Text, fontSize = 13.sp)
                            }
                        }
                    }
                }
                // Inline media choice cards before paid
                val allChoices = buildList {
                    extraChoice?.let { add(it) }
                    addAll(snap?.mediaChoices.orEmpty())
                }
                items(allChoices) { choice ->
                    InlineChoiceCard(choice = choice) { opt ->
                        val runChoice: suspend () -> Unit = {
                            val cfg = config
                            if (cfg != null) {
                                phoneCall(cfg, store) { it.generateMediaFromChoice(opt.payloadJson) }
                                extraChoice = null
                                refreshAll()
                            }
                        }
                        if (opt.paid) {
                            confirmDialog = PendingConfirm(
                                title = "Use paid service?",
                                body = "${opt.label}. ${opt.note}",
                                confirmLabel = "Yes, continue",
                                action = runChoice,
                            )
                        } else {
                            scope.launch {
                                try { runChoice() } catch (e: Exception) { error = OwnerParser.message(e) }
                            }
                        }
                    }
                }
            } else if (active?.isTeam == true) {
                // Team-connected bot thread (keeps existing Team chat, files & Needs-you working)
                val feed = TeamParser.feed(teamChat, active.id)
                if (feed.isEmpty()) {
                    item { EmptyChatHint(activeName, "Send a message to $activeName on your PC.") }
                }
                items(feed, key = { it.id }) { item ->
                    TeamFeedBubble(
                        item = item,
                        config = config,
                        store = store,
                        onQuickReply = { option -> sendMessage(option) },
                    )
                }
            }
            if (sending) {
                item {
                    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(4.dp)) {
                        CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp, color = MiniColors.Purple)
                        Spacer(Modifier.width(8.dp))
                        Text("$activeName is replying…", color = MiniColors.Muted, fontSize = 12.sp)
                    }
                }
            }
            item(key = "chat_bottom_anchor") {
                Spacer(Modifier.height(1.dp))
            }
        }

        // Pending decisions stay above the composer, even while images load.
        val snap = builtinSnapshot
        if (active?.isBuiltin == true && (snap?.pendingApproval != null || !snap?.gateApprovals.isNullOrEmpty())) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = 280.dp)
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 12.dp, vertical = 6.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                // Inline built-in tool approval card
                val pend = snap?.pendingApproval
                if (pend != null) {
                        InlineApprovalCard(
                            title = "Permission needed: ${pend.tool}",
                            summary = pend.summary.ifBlank { pend.message },
                            paidNote = null,
                            onAllow = {
                                confirmDialog = PendingConfirm(
                                    title = "Allow ${pend.tool}?",
                                    body = pend.summary.ifBlank { "Let $activeName run this step?" },
                                    confirmLabel = "Yes, allow",
                                    action = {
                                        val cfg = config ?: return@PendingConfirm
                                        phoneCall(cfg, store) { it.decideBuiltinApproval(active.id, pend.id, true) }
                                        refreshAll()
                                    },
                                )
                            },
                            onDeny = {
                                confirmDialog = PendingConfirm(
                                    title = "Deny ${pend.tool}?",
                                    body = "Stop this step and tell $activeName not to run it?",
                                    confirmLabel = "Yes, deny",
                                    action = {
                                        val cfg = config ?: return@PendingConfirm
                                        phoneCall(cfg, store) { it.decideBuiltinApproval(active.id, pend.id, false) }
                                        refreshAll()
                                    },
                                )
                            },
                        )
                }
                // Inline gate / paid-cloud approval cards
                snap?.gateApprovals.orEmpty().forEach { item ->
                    val priceNote = if (item.paid && item.estimatedCostUsd != null) {
                        String.format("Estimated cost: $%.2f", item.estimatedCostUsd)
                    } else if (item.paid) "Paid service" else null
                    InlineApprovalCard(
                        title = if (item.paid) "Paid option needs your OK" else "Approval needed",
                        summary = item.summary.ifBlank { item.kind },
                        paidNote = priceNote,
                        onAllow = {
                            confirmDialog = PendingConfirm(
                                title = "Approve this?",
                                body = item.summary.ifBlank { item.kind },
                                confirmLabel = "Yes, approve",
                                action = {
                                    val cfg = config ?: return@PendingConfirm
                                    phoneCall(cfg, store) { it.decideApproval(item.id, true) }
                                    refreshAll()
                                },
                            )
                        },
                        onDeny = {
                            confirmDialog = PendingConfirm(
                                title = "Deny this?",
                                body = item.summary.ifBlank { item.kind },
                                confirmLabel = "Yes, deny",
                                action = {
                                    val cfg = config ?: return@PendingConfirm
                                    phoneCall(cfg, store) { it.decideApproval(item.id, false) }
                                    refreshAll()
                                },
                            )
                        },
                    )
                }
            }
        }

        // Pending attachment chips
        if (attached.isNotEmpty()) {
            LazyRow(
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(attached) { pic ->
                    Surface(
                        color = MiniColors.SurfaceHigh,
                        shape = RoundedCornerShape(10.dp),
                        border = androidx.compose.foundation.BorderStroke(1.dp, MiniColors.Outline),
                    ) {
                        Row(
                            Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(Icons.Filled.AttachFile, contentDescription = null, tint = MiniColors.Teal, modifier = Modifier.size(14.dp))
                            Spacer(Modifier.width(4.dp))
                            Text(pic.name, color = MiniColors.Text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            Spacer(Modifier.width(6.dp))
                            Icon(
                                Icons.Filled.Close,
                                contentDescription = "Remove attachment",
                                tint = MiniColors.Muted,
                                modifier = Modifier.size(14.dp).clickable { attached = attached - pic },
                            )
                        }
                    }
                }
            }
        }

        // Compact Grok Bot-style Composer Bar
        Surface(color = MiniColors.Surface, tonalElevation = 0.dp) {
            Row(
                Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 8.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                IconButton(
                    onClick = { showPlusMenu = true },
                    modifier = Modifier.testTag("composer_plus_button"),
                ) {
                    Icon(Icons.Filled.Add, contentDescription = "Attach", tint = MiniColors.Text)
                }
                OutlinedTextField(
                    value = input,
                    onValueChange = { input = it },
                    placeholder = { Text("Message $activeName…", color = MiniColors.Muted, fontSize = 14.sp) },
                    modifier = Modifier.weight(1f).testTag("chat_input"),
                    maxLines = 4,
                    shape = RoundedCornerShape(22.dp),
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedContainerColor = MiniColors.SurfaceHigh,
                        unfocusedContainerColor = MiniColors.SurfaceHigh,
                        focusedBorderColor = MiniColors.Purple,
                        unfocusedBorderColor = MiniColors.Outline,
                        focusedTextColor = MiniColors.Text,
                        unfocusedTextColor = MiniColors.Text,
                    ),
                )
                IconButton(onClick = {
                    if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) {
                        startVoiceInput()
                    } else {
                        micPermission.launch(Manifest.permission.RECORD_AUDIO)
                    }
                }) {
                    Icon(
                        Icons.Filled.Mic,
                        contentDescription = "Voice input",
                        tint = if (listening) MiniColors.Amber else MiniColors.Muted,
                    )
                }
                IconButton(
                    onClick = { sendMessage() },
                    enabled = !sending && (input.isNotBlank() || attached.isNotEmpty()),
                    modifier = Modifier.testTag("chat_send_button"),
                ) {
                    Icon(
                        Icons.AutoMirrored.Filled.Send,
                        contentDescription = "Send",
                        tint = if (!sending && (input.isNotBlank() || attached.isNotEmpty())) MiniColors.Purple else MiniColors.Muted,
                    )
                }
            }
        }
    }

    // Agent Switcher Bottom Sheet
    if (showSwitcher) {
        ModalBottomSheet(
            onDismissRequest = { showSwitcher = false },
            containerColor = MiniColors.Surface,
        ) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                Text("Switch agent", color = MiniColors.Text, fontWeight = FontWeight.Bold, fontSize = 17.sp)
                Spacer(Modifier.height(10.dp))
                agents.forEach { ag ->
                    val isCurrent = ag.id == active?.id && ag.kind == active.kind
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(if (isCurrent) MiniColors.SurfaceHigh else Color.Transparent)
                            .clickable {
                                selectedAgent = ag
                                showSwitcher = false
                            }
                            .padding(horizontal = 10.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        AgentAvatar(name = ag.name, status = ag.status, size = 36.dp)
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f)) {
                            Text(ag.name, color = MiniColors.Text, fontWeight = FontWeight.Medium, fontSize = 14.sp)
                            Text(
                                if (ag.isTeam) "Connected bot" else if (ag.isPrivate) "Built-in · Private" else "Built-in agent",
                                color = MiniColors.Muted,
                                fontSize = 11.sp,
                            )
                        }
                        if (isCurrent) {
                            Icon(Icons.Filled.Check, contentDescription = "Selected", tint = MiniColors.Purple, modifier = Modifier.size(18.dp))
                        }
                    }
                }
                Spacer(Modifier.height(18.dp))
            }
        }
    }

    // + Menu Bottom Sheet (Photo / File)
    if (showPlusMenu) {
        ModalBottomSheet(
            onDismissRequest = { showPlusMenu = false },
            containerColor = MiniColors.Surface,
        ) {
            Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Add to message", color = MiniColors.Text, fontWeight = FontWeight.Bold, fontSize = 16.sp)
                Surface(
                    color = MiniColors.SurfaceHigh,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth().clickable {
                        showPlusMenu = false
                        photoPicker.launch(arrayOf("image/*"))
                    }.testTag("plus_menu_photo"),
                ) {
                    Row(Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Filled.Image, contentDescription = null, tint = MiniColors.Teal)
                        Spacer(Modifier.width(12.dp))
                        Column {
                            Text("Photo", color = MiniColors.Text, fontWeight = FontWeight.Medium, fontSize = 14.sp)
                            Text("Send a picture from your phone", color = MiniColors.Muted, fontSize = 12.sp)
                        }
                    }
                }
                Surface(
                    color = MiniColors.SurfaceHigh,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth().clickable {
                        showPlusMenu = false
                        filePicker.launch(arrayOf("*/*"))
                    }.testTag("plus_menu_file"),
                ) {
                    Row(Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Filled.Description, contentDescription = null, tint = MiniColors.Purple)
                        Spacer(Modifier.width(12.dp))
                        Column {
                            Text("File", color = MiniColors.Text, fontWeight = FontWeight.Medium, fontSize = 14.sp)
                            Text("PDF, text, documents or zip (up to 8 MB)", color = MiniColors.Muted, fontSize = 12.sp)
                        }
                    }
                }
                Spacer(Modifier.height(18.dp))
            }
        }
    }

    // Explicit Confirmation Dialog for Allow / Deny / Paid actions
    confirmDialog?.let { pending ->
        AlertDialog(
            onDismissRequest = { confirmDialog = null },
            containerColor = MiniColors.Surface,
            title = { Text(pending.title, color = MiniColors.Text) },
            text = { Text(pending.body, color = MiniColors.Muted) },
            confirmButton = {
                Button(onClick = {
                    val act = pending.action
                    confirmDialog = null
                    scope.launch {
                        try { act() } catch (e: Exception) { error = OwnerParser.message(e) }
                    }
                }) { Text(pending.confirmLabel) }
            },
            dismissButton = {
                TextButton(onClick = { confirmDialog = null }) { Text("Cancel") }
            },
        )
    }
}

@Composable
private fun EmptyChatHint(agentName: String, subtitle: String) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = 36.dp, horizontal = 20.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        AgentAvatar(name = agentName, status = "ready", size = 54.dp)
        Spacer(Modifier.height(12.dp))
        Text(agentName, color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 17.sp)
        Spacer(Modifier.height(6.dp))
        Text(subtitle, color = MiniColors.Muted, fontSize = 13.sp)
    }
}

@Composable
private fun BuiltinMessageBubble(
    msg: BuiltinMessage,
    agentName: String,
    config: PairingConfig?,
    store: PairingStore,
) {
    val align = if (msg.isUser) Alignment.End else Alignment.Start
    val bg = if (msg.isUser) MiniColors.Purple.copy(alpha = 0.24f) else MiniColors.Surface
    val border = if (msg.isUser) MiniColors.Purple.copy(alpha = 0.45f) else MiniColors.Outline.copy(alpha = 0.6f)
    Column(Modifier.fillMaxWidth(), horizontalAlignment = align) {
        if (!msg.isUser) {
            Text(agentName, color = MiniColors.Muted, fontSize = 11.sp, modifier = Modifier.padding(start = 4.dp, bottom = 2.dp))
        }
        Surface(
            color = bg,
            shape = RoundedCornerShape(16.dp),
            border = androidx.compose.foundation.BorderStroke(1.dp, border),
            modifier = Modifier.widthIn(max = 310.dp),
        ) {
            Column(Modifier.padding(horizontal = 12.dp, vertical = 9.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (msg.content.isNotBlank()) {
                    Text(msg.content, color = MiniColors.Text, fontSize = 14.sp, lineHeight = 20.sp)
                }
                msg.mediaItems.forEach { media ->
                    InlineMediaCard(media = media, config = config, store = store)
                }
            }
        }
    }
}

@Composable
private fun InlineMediaCard(
    media: MediaItem,
    config: PairingConfig?,
    store: PairingStore,
) {
    var bmp by remember(media.url) { mutableStateOf(MediaBitmapCache.get(media.url)) }
    LaunchedEffect(media.url) {
        if (media.image && bmp == null && config != null) {
            runCatching {
                val bytes = phoneCall(config, store) { it.fetchMediaBytes(media.url) }
                val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
                if (decoded != null) {
                    MediaBitmapCache.put(media.url, decoded)
                    bmp = decoded
                }
            }
        }
    }
    Surface(
        color = MiniColors.SurfaceHigh,
        shape = RoundedCornerShape(12.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, MiniColors.Outline),
        modifier = Modifier.fillMaxWidth().testTag("media_card_" + media.name),
    ) {
        Column(Modifier.padding(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (media.image) {
                // Reserve the same space before and after loading so later messages don't jump.
                val current = bmp
                if (current != null) {
                    Image(
                        bitmap = current.asImageBitmap(),
                        contentDescription = media.name,
                        contentScale = ContentScale.Crop,
                        modifier = Modifier.fillMaxWidth().height(120.dp).clip(RoundedCornerShape(8.dp)),
                    )
                } else {
                    Box(Modifier.fillMaxWidth().height(120.dp).clip(RoundedCornerShape(8.dp)))
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    if (media.image) Icons.Filled.Image else Icons.Filled.Description,
                    contentDescription = null,
                    tint = MiniColors.Teal,
                    modifier = Modifier.size(16.dp),
                )
                Spacer(Modifier.width(6.dp))
                val displayName = if (media.path.replace('\\', '/').contains("/phone-chat-uploads/"))
                    media.name.replace(Regex("^[0-9a-f]{32}-"), "")
                else media.name
                Text(displayName, color = MiniColors.Text, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

@Composable
private fun InlineApprovalCard(
    title: String,
    summary: String,
    paidNote: String?,
    onAllow: () -> Unit,
    onDeny: () -> Unit,
) {
    Card(
        colors = CardDefaults.cardColors(containerColor = MiniColors.AmberSurface),
        shape = RoundedCornerShape(14.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, MiniColors.Amber.copy(alpha = 0.6f)),
        modifier = Modifier.fillMaxWidth().testTag("inline_approval_card"),
    ) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(title, color = MiniColors.Amber, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
            if (summary.isNotBlank()) {
                Text(summary, color = MiniColors.Text, fontSize = 13.sp)
            }
            if (!paidNote.isNullOrBlank()) {
                Text(paidNote, color = MiniColors.Warn, fontSize = 12.sp, fontWeight = FontWeight.Medium)
            }
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Button(
                    onClick = onAllow,
                    colors = ButtonDefaults.buttonColors(containerColor = MiniColors.Good, contentColor = Color(0xFF062016)),
                    modifier = Modifier.weight(1f).testTag("inline_allow_button"),
                ) { Text("Allow", fontWeight = FontWeight.SemiBold) }
                OutlinedButton(
                    onClick = onDeny,
                    modifier = Modifier.weight(1f).testTag("inline_deny_button"),
                ) { Text("Deny", color = MiniColors.Bad) }
            }
        }
    }
}

@Composable
private fun InlineChoiceCard(
    choice: MediaChoiceCard,
    onPick: (MediaChoiceOption) -> Unit,
) {
    Card(
        colors = CardDefaults.cardColors(containerColor = MiniColors.SurfaceHigh),
        shape = RoundedCornerShape(14.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, MiniColors.Purple.copy(alpha = 0.55f)),
        modifier = Modifier.fillMaxWidth().testTag("inline_choice_card"),
    ) {
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Choose how to make this ${choice.category}", color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
            Text(choice.message, color = MiniColors.Muted, fontSize = 12.sp)
            choice.options.forEach { opt ->
                OutlinedButton(
                    onClick = { onPick(opt) },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(Modifier.fillMaxWidth()) {
                        Text(opt.label, color = if (opt.paid) MiniColors.Amber else MiniColors.Text, fontSize = 13.sp)
                        if (opt.note.isNotBlank()) {
                            Text(opt.note, color = MiniColors.Muted, fontSize = 11.sp)
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun TeamFeedBubble(
    item: FeedItem,
    config: PairingConfig?,
    store: PairingStore,
    onQuickReply: (String) -> Unit,
) {
    val isMine = item is FeedItem.Mine
    val align = if (isMine) Alignment.End else Alignment.Start
    val text = when (item) {
        is FeedItem.Mine -> item.message.text
        is FeedItem.Bot -> item.post.text
    }
    val files = when (item) {
        is FeedItem.Mine -> item.message.files
        is FeedItem.Bot -> item.post.files
    }
    val needsYou = item is FeedItem.Bot && item.post.needsYou
    val bg = when {
        needsYou -> MiniColors.AmberSurface
        isMine -> MiniColors.Purple.copy(alpha = 0.24f)
        else -> MiniColors.Surface
    }
    val border = when {
        needsYou -> MiniColors.Amber.copy(alpha = 0.65f)
        isMine -> MiniColors.Purple.copy(alpha = 0.45f)
        else -> MiniColors.Outline.copy(alpha = 0.6f)
    }
    Column(Modifier.fillMaxWidth(), horizontalAlignment = align) {
        Surface(
            color = bg,
            shape = RoundedCornerShape(16.dp),
            border = androidx.compose.foundation.BorderStroke(1.dp, border),
            modifier = Modifier.widthIn(max = 310.dp),
        ) {
            Column(Modifier.padding(horizontal = 12.dp, vertical = 9.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                if (text.isNotBlank()) {
                    Text(text, color = MiniColors.Text, fontSize = 14.sp, lineHeight = 20.sp)
                }
                files.forEach { att ->
                    InlineMediaCard(
                        media = MediaItem(name = att.name, path = att.id, image = att.image, video = false, url = "/api/team/file/" + att.id),
                        config = config,
                        store = store,
                    )
                }
                if (item is FeedItem.Bot && item.post.isQuestion && item.post.options.isNotEmpty()) {
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        item.post.options.forEach { opt ->
                            AssistChip(onClick = { onQuickReply(opt) }, label = { Text(opt, fontSize = 12.sp) })
                        }
                    }
                }
            }
        }
    }
}