package org.osminiai.mini

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.activity.result.PickVisualMediaRequest
import android.util.LruCache
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Reply
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.automirrored.filled.VolumeOff
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.automirrored.filled.OpenInNew
import androidx.compose.material.icons.filled.AttachFile
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.Link
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Badge
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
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
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MiniChatActivity : ComponentActivity() {
    private val filterFromIntent = MutableStateFlow<String?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        filterFromIntent.value = intent?.getStringExtra(EXTRA_BOT)
        setContent { MiniTheme { ChatScreen(filterFromIntent) } }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        filterFromIntent.value = intent.getStringExtra(EXTRA_BOT)
    }

    override fun onResume() {
        super.onResume()
        MiniState.clearUnread()
        Notifications.clearMessages(this)
    }

    companion object {
        const val EXTRA_BOT = "org.osminiai.mini.extra.BOT"
    }
}

private const val ALL: String = "\u0000all"

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ChatScreen(filterFlow: MutableStateFlow<String?>) {
    val context = LocalContext.current
    val store = remember { PairingStore(context) }
    val scope = rememberCoroutineScope()
    val lifecycle = LocalLifecycleOwner.current.lifecycle

    var config by remember { mutableStateOf(store.load()) }
    val cached by MiniState.latestChat.collectAsState()
    var chat by remember { mutableStateOf(cached ?: TeamChat.EMPTY) }
    val connection by MiniState.connection.collectAsState()
    var error by remember { mutableStateOf<String?>(null) }
    var loading by remember { mutableStateOf(false) }
    val intentFilter by filterFlow.collectAsState()
    var filter by remember { mutableStateOf(ALL) }
    var replyTo by remember { mutableStateOf<TeamPost?>(null) }
    var targetBot by remember { mutableStateOf<String?>(null) }
    var draft by remember { mutableStateOf("") }
    var sending by remember { mutableStateOf(false) }
    var pictures by remember { mutableStateOf(emptyList<Selection>()) }
    var preparing by remember { mutableStateOf(false) }
    val cache = remember(config) { LruCache<String, Bitmap>(32) }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(MAX_IMAGES)) { uris ->
        val remaining = MAX_IMAGES - pictures.size
        if (uris.size > remaining) {
            Toast.makeText(context, "Only the first $remaining will be added (4 maximum)", Toast.LENGTH_LONG).show()
        }
        preparing = true
        scope.launch {
            try {
                for (uri in uris.take(remaining)) {
                    try {
                        pictures = pictures + withContext(Dispatchers.Main.immediate) {
                            preparePicture(context.contentResolver, uri)
                        }
                    } catch (e: Exception) {
                        if (e is kotlinx.coroutines.CancellationException) throw e
                        Toast.makeText(context, "Couldn't prepare this picture. Try another image.", Toast.LENGTH_LONG).show()
                    }
                }
            } finally {
                preparing = false
            }
        }
    }
    var autoRead by remember { mutableStateOf(store.autoRead) }
    val lastSource by MiniVoicePlayer.lastSource.collectAsState()
    val speaking by MiniVoicePlayer.speaking.collectAsState()
    var speakingId by remember { mutableStateOf<String?>(null) }
    var preview by remember { mutableStateOf<Attachment?>(null) }
    // Option replies: post key -> option in flight / options already sent this session.
    var optionSending by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    var optionSent by remember { mutableStateOf<Map<String, Set<String>>>(emptyMap()) }

    LaunchedEffect(intentFilter) { intentFilter?.let { filter = it; filterFlow.value = null } }
    LaunchedEffect(speaking) { if (!speaking) speakingId = null }

    suspend fun refresh() {
        val cfg = config ?: return
        loading = true
        try {
            val c = withContext(Dispatchers.Main.immediate) {
                TeamApi(cfg).withFallback(cfg, store) { api, _ -> api.fetchChat() }
            }
            if (store.load()?.host != cfg.host) config = store.load()
            chat = c
            MiniState.latestChat.value = c
            MiniState.connection.value = Connection.CONNECTED
            error = null
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            MiniState.connection.value = Connection.ERROR
            error = TeamApi.describe(e, cfg.host)
        } finally {
            loading = false
        }
    }

    LaunchedEffect(lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            while (true) {
                refresh()
                delay(5_000)
            }
        }
    }

    val bots = chat.bots
    val activeFilter = filter.takeIf { it != ALL }
    val feed = remember(chat, activeFilter) { TeamParser.feed(chat, activeFilter) }
    val composeBot = replyTo?.bot ?: activeFilter ?: targetBot ?: bots.firstOrNull()

    val listState = rememberLazyListState()
    LaunchedEffect(feed.size, activeFilter) {
        if (feed.isNotEmpty()) listState.animateScrollToItem(feed.size - 1)
    }

    fun speak(id: String, text: String) {
        if (speaking && speakingId == id) { MiniVoicePlayer.stop(); return }
        speakingId = id
        MiniVoicePlayer.speak(text)
    }

    fun send() {
        val cfg = config ?: return
        val bot = composeBot ?: return
        val text = draft.trim()
        if ((text.isEmpty() && pictures.isEmpty()) || sending || preparing) return
        val files = pictures.map { it.picture }
        val reply = replyTo
        sending = true
        scope.launch {
            try {
                withContext(Dispatchers.Main.immediate) {
                    TeamApi(cfg).withFallback(cfg, store) { api, _ -> api.sendMessage(bot, text, reply?.id, files) }
                }
                draft = ""
                pictures = emptyList()
                if (replyTo == reply) replyTo = null
                refresh()
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
                val rejected = (e as? HostFailures)?.failures.orEmpty().any {
                    (it.second as? ApiException)?.code in listOf(400, 404, 413, 415, 422)
                }
                val reason = if (files.isNotEmpty() && rejected)
                    "PC rejected pictures. Check the file size and update OSminiAI to 1.9.6 or later."
                else TeamApi.describe(e, cfg.host)
                Toast.makeText(context, "Send failed: $reason", Toast.LENGTH_LONG).show()
            } finally {
                sending = false
            }
        }
    }

    fun sendOption(post: TeamPost, option: String) {
        val cfg = config ?: return
        val key = post.key
        // Guard against double taps: one in-flight option per card, and never resend the same one.
        if (optionSending.containsKey(key) || optionSent[key]?.contains(option) == true) return
        if (post.bot.isBlank()) return
        optionSending = optionSending + (key to option)
        scope.launch {
            try {
                withContext(Dispatchers.Main.immediate) {
                    TeamApi(cfg).withFallback(cfg, store) { api, _ -> api.sendMessage(post.bot, option, post.id.takeIf { it.isNotBlank() }) }
                }
                optionSent = optionSent + (key to (optionSent[key].orEmpty() + option))
                Toast.makeText(context, "Sent \"$option\" to ${post.bot}", Toast.LENGTH_SHORT).show()
                refresh()
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
                Toast.makeText(context, "Send failed: " + TeamApi.describe(e, cfg.host), Toast.LENGTH_LONG).show()
            } finally {
                optionSending = optionSending - key
            }
        }
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.surface),
                title = {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box {
                            MiniAvatar(36.dp)
                            val dot = when (connection) {
                                Connection.CONNECTED -> MiniColors.Good
                                Connection.ERROR -> MiniColors.Bad
                                Connection.UNKNOWN -> MiniColors.Warn
                            }
                            Box(
                                Modifier.align(Alignment.BottomEnd).size(11.dp)
                                    .background(MaterialTheme.colorScheme.surface, CircleShape).padding(2.dp)
                                    .background(dot, CircleShape)
                            )
                        }
                        Spacer(Modifier.width(10.dp))
                        Column {
                            Text("Mini Team", color = MiniColors.Text, fontWeight = FontWeight.Bold, fontSize = 18.sp)
                            Text(
                                when (connection) {
                                    Connection.CONNECTED -> "Connected · ${bots.size} bot${if (bots.size == 1) "" else "s"}"
                                    Connection.ERROR -> "Offline"
                                    Connection.UNKNOWN -> "Connecting…"
                                },
                                fontSize = 11.sp, color = MiniColors.Muted,
                            )
                        }
                    }
                },
                actions = {
                    IconButton(onClick = {
                        autoRead = !autoRead
                        store.autoRead = autoRead
                        if (!autoRead) MiniVoicePlayer.stop()
                        Toast.makeText(context, if (autoRead) "Auto-read replies ON" else "Auto-read replies OFF", Toast.LENGTH_SHORT).show()
                    }) {
                        BadgedBox(badge = {
                            Badge(containerColor = if (lastSource == VoiceSource.ANDROID_TTS) MiniColors.Warn else MiniColors.Teal) {
                                Text(if (lastSource == VoiceSource.ANDROID_TTS) "Phone" else "PC", fontSize = 8.sp, color = Color.Black)
                            }
                        }) {
                            Icon(
                                if (autoRead) Icons.AutoMirrored.Filled.VolumeUp else Icons.AutoMirrored.Filled.VolumeOff,
                                contentDescription = if (autoRead) "Voice on" else "Voice off",
                                tint = if (autoRead) MiniColors.Teal else MiniColors.Muted,
                            )
                        }
                    }
                    IconButton(onClick = { scope.launch { refresh() } }) {
                        if (loading) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                        else Icon(Icons.Filled.Refresh, "Refresh")
                    }
                    IconButton(onClick = {
                        context.startActivity(Intent(context, OwnerActivity::class.java))
                    }) { Icon(Icons.Filled.AttachFile, "Files, approvals and agents") }
                    IconButton(onClick = {
                        context.startActivity(Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                    }) { Icon(Icons.Filled.Settings, "Settings") }
                },
            )
        },
        bottomBar = {
            Composer(
                bots = bots,
                showBotPicker = activeFilter == null && replyTo == null,
                selectedBot = composeBot,
                onBotSelected = { targetBot = it },
                replyTo = replyTo,
                onCancelReply = { replyTo = null },
                draft = draft,
                onDraft = { draft = it },
                pictures = pictures,
                onRemove = { pictures = pictures - it },
                onPick = { picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)) },
                sending = sending || preparing,
                enabled = config != null && composeBot != null,
                onSend = ::send,
            )
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            // Filter chips
            LazyRow(
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                item {
                    FilterChip(
                        selected = activeFilter == null, onClick = { filter = ALL },
                        label = { Text("All bots") },
                        colors = FilterChipDefaults.filterChipColors(
                            selectedContainerColor = MaterialTheme.colorScheme.primaryContainer,
                        ),
                    )
                }
                items(bots, key = { it }) { b ->
                    FilterChip(
                        selected = activeFilter == b, onClick = { filter = b },
                        label = { Text(b) },
                        leadingIcon = { Box(Modifier.size(8.dp).background(botColor(b), CircleShape)) },
                        colors = FilterChipDefaults.filterChipColors(
                            selectedContainerColor = MaterialTheme.colorScheme.primaryContainer,
                        ),
                    )
                }
            }
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)

            error?.let {
                Surface(color = Color(0x33F87171), modifier = Modifier.fillMaxWidth()) {
                    Text(it, Modifier.padding(12.dp), fontSize = 13.sp)
                }
            }
            if (config == null) {
                EmptyState("Not paired yet", "Open Settings and scan the QR code from OSminiAI on your PC.")
            } else if (feed.isEmpty()) {
                EmptyState(
                    if (loading && chat === TeamChat.EMPTY) "Loading…" else "No messages yet",
                    if (activeFilter != null) "Nothing from $activeFilter yet." else "Bot updates and your messages will appear here.",
                )
            } else {
                val attachment: @Composable (Attachment) -> Unit = { file ->
                    config?.let { ChatAttachment(it, store, cache, file) { preview = file } }
                }
                LazyColumn(
                    state = listState,
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(12.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    items(feed, key = { (if (it is FeedItem.Mine) "m:" else "p:") + it.id }) { item ->
                        when (item) {
                            is FeedItem.Bot -> BotCard(
                                item,
                                speaking = speaking && speakingId == item.id,
                                onSpeak = {
                                    val p = item.post
                                    speak(item.id, if (p.needsYou) PostFormat.speech(p) else "${p.bot}. ${p.text}")
                                },
                                onReply = { replyTo = item.post },
                                sendingOption = optionSending[item.post.key],
                                sentOptions = remember(chat, optionSent, item.post.key) {
                                    optionSent[item.post.key].orEmpty() + chat.messages
                                        .filter { it.replyTo != null && it.replyTo == item.post.id }
                                        .map { it.text.trim() }
                                },
                                onOption = { sendOption(item.post, it) },
                                attachment = attachment,
                            )
                            is FeedItem.Mine -> MineCard(item, attachment)
                        }
                    }
                }
            }
        }
    }

    preview?.let { a -> config?.let { ImagePreviewDialog(it, a) { preview = null } } }
}

@Composable
private fun EmptyState(title: String, subtitle: String) {
    Column(
        Modifier.fillMaxSize().padding(32.dp),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        MiniAvatar(88.dp, Modifier.alpha(0.85f))
        Spacer(Modifier.size(16.dp))
        Text(title, fontWeight = FontWeight.SemiBold, fontSize = 17.sp)
        Text(subtitle, color = MiniColors.Muted, fontSize = 13.sp)
    }
}

@Composable
private fun BotPill(bot: String) {
    val c = botColor(bot)
    Text(
        bot.ifBlank { "bot" },
        fontSize = 12.sp, fontWeight = FontWeight.SemiBold, color = c,
        modifier = Modifier.background(c.copy(alpha = 0.16f), RoundedCornerShape(50)).padding(horizontal = 9.dp, vertical = 3.dp),
    )
}

@Composable
private fun QuoteBox(q: Quote) {
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(Color(0x22FFFFFF)).padding(8.dp),
    ) {
        Box(Modifier.width(3.dp).heightIn(min = 18.dp).background(if (q.mine) MiniColors.Purple else botColor(q.bot)))
        Spacer(Modifier.width(8.dp))
        Column {
            Text(if (q.mine) "You → ${q.bot}" else q.bot, fontSize = 11.sp, color = MiniColors.Muted, fontWeight = FontWeight.SemiBold)
            Text(q.text, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, color = MiniColors.Muted)
        }
    }
}

private val urlRegex = Regex("""https?://[^\s<>"')\]]+""")

@Composable
private fun LinkifiedText(text: String) {
    val styles = TextLinkStyles(SpanStyle(color = MiniColors.Teal, textDecoration = TextDecoration.Underline))
    val annotated = remember(text) {
        buildAnnotatedString {
            var last = 0
            for (m in urlRegex.findAll(text)) {
                append(text.substring(last, m.range.first))
                pushLink(LinkAnnotation.Url(m.value, styles))
                append(m.value)
                pop()
                last = m.range.last + 1
            }
            append(text.substring(last))
        }
    }
    Text(annotated, fontSize = 15.sp, lineHeight = 21.sp)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun BotCard(
    item: FeedItem.Bot,
    speaking: Boolean,
    onSpeak: () -> Unit,
    onReply: () -> Unit,
    attachment: @Composable (Attachment) -> Unit,
    sendingOption: String? = null,
    sentOptions: Set<String> = emptySet(),
    onOption: (String) -> Unit = {},
) {
    val post = item.post
    val uri = LocalUriHandler.current
    val shape = RoundedCornerShape(topStart = 4.dp, topEnd = 18.dp, bottomEnd = 18.dp, bottomStart = 18.dp)
    val borderColor = when {
        speaking -> MiniColors.Teal
        post.needsYou -> MiniColors.Amber
        else -> Color.Transparent
    }
    Surface(
        shape = shape,
        color = if (post.needsYou) MiniColors.AmberSurface else MaterialTheme.colorScheme.surface,
        modifier = Modifier.fillMaxWidth(if (post.needsYou) 0.98f else 0.94f)
            .border(if (post.needsYou) 2.dp else 1.dp, borderColor, shape),
    ) {
        Column(Modifier.padding(start = 12.dp, end = 4.dp, top = 10.dp, bottom = 2.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                BotPill(post.bot)
                Spacer(Modifier.width(8.dp))
                Text(TimeFormat.relative(post.at), fontSize = 11.sp, color = MiniColors.Muted, modifier = Modifier.weight(1f))
                PostFormat.badge(post)?.let { NeedsYouBadge(it) }
                if (post.needsYou) Spacer(Modifier.width(8.dp))
            }
            Column(Modifier.padding(end = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                item.quote?.let { QuoteBox(it) }
                if (post.text.isNotBlank()) LinkifiedText(post.text)
                if (post.needsYou) {
                    NeedsYouSection(
                        post = post,
                        sendingOption = sendingOption,
                        sentOptions = sentOptions,
                        onOption = onOption,
                        onOpenLink = { link -> runCatching { uri.openUri(link) } },
                    )
                }
                val inlineLinks = !post.isApproval
                if ((inlineLinks && post.links.isNotEmpty()) || post.files.isNotEmpty()) {
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (inlineLinks) post.links.forEach { link ->
                            AttachmentBadge(Icons.Filled.Link, link.removePrefix("https://").removePrefix("http://").take(40)) {
                                runCatching { uri.openUri(link) }
                            }
                        }
                        post.files.forEach { attachment(it) }
                    }
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Spacer(Modifier.weight(1f))
                TextButton(onClick = onSpeak) {
                    if (speaking) {
                        SpeakingIcon()
                    } else {
                        Icon(Icons.AutoMirrored.Filled.VolumeUp, null, Modifier.size(18.dp))
                    }
                    Spacer(Modifier.width(4.dp))
                    Text(if (speaking) "Stop" else "Speak", fontSize = 13.sp)
                }
                TextButton(onClick = onReply) {
                    Icon(Icons.AutoMirrored.Filled.Reply, null, Modifier.size(18.dp))
                    Spacer(Modifier.width(4.dp))
                    Text("Reply", fontSize = 13.sp)
                }
            }
        }
    }
}

@Composable
private fun NeedsYouBadge(label: String) {
    Row(
        Modifier.clip(RoundedCornerShape(50)).background(MiniColors.Amber).padding(horizontal = 9.dp, vertical = 3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("●", fontSize = 9.sp, color = Color(0xFF3B2300))
        Spacer(Modifier.width(4.dp))
        Text(label, fontSize = 11.sp, fontWeight = FontWeight.Bold, color = Color(0xFF3B2300))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun NeedsYouSection(
    post: TeamPost,
    sendingOption: String?,
    sentOptions: Set<String>,
    onOption: (String) -> Unit,
    onOpenLink: (String) -> Unit,
) {
    post.distinctQuestion?.let { q ->
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).background(MiniColors.Amber.copy(alpha = 0.14f))
                .padding(10.dp),
        ) {
            Box(Modifier.width(3.dp).heightIn(min = 20.dp).background(MiniColors.Amber))
            Spacer(Modifier.width(8.dp))
            Text(q, fontSize = 16.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold, color = MiniColors.Text)
        }
    }
    if (post.isApproval) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp)).background(Color(0x33F59E0B))
                .border(1.dp, MiniColors.Amber.copy(alpha = 0.7f), RoundedCornerShape(10.dp)).padding(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(Icons.Filled.Info, null, Modifier.size(18.dp), tint = MiniColors.Amber)
            Spacer(Modifier.width(8.dp))
            Text(PostFormat.APPROVAL_NOTICE, fontSize = 13.sp, color = MiniColors.Text)
        }
        post.links.forEach { link ->
            Button(
                onClick = { onOpenLink(link) },
                colors = ButtonDefaults.buttonColors(containerColor = MiniColors.Amber, contentColor = Color(0xFF231500)),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Icon(Icons.AutoMirrored.Filled.OpenInNew, null, Modifier.size(18.dp))
                Spacer(Modifier.width(6.dp))
                Text(
                    "Open link · " + link.removePrefix("https://").removePrefix("http://").take(36),
                    fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
        }
        return
    }
    if (post.options.isNotEmpty()) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            post.options.forEach { option ->
                val inFlight = sendingOption == option
                val sent = option in sentOptions
                AssistChip(
                    onClick = { onOption(option) },
                    enabled = sendingOption == null && !sent,
                    label = { Text(option, fontWeight = FontWeight.SemiBold) },
                    leadingIcon = when {
                        inFlight -> { { CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp, color = MiniColors.Amber) } }
                        sent -> { { Icon(Icons.Filled.Check, "Sent", Modifier.size(16.dp), tint = MiniColors.Good) } }
                        else -> null
                    },
                    colors = AssistChipDefaults.assistChipColors(
                        containerColor = MiniColors.Amber.copy(alpha = 0.18f),
                        labelColor = MiniColors.Text,
                        disabledContainerColor = MiniColors.Amber.copy(alpha = 0.08f),
                        disabledLabelColor = MiniColors.Muted,
                    ),
                    border = AssistChipDefaults.assistChipBorder(
                        enabled = true, borderColor = MiniColors.Amber.copy(alpha = if (sent) 0.35f else 0.8f),
                    ),
                )
            }
        }
        val status = when {
            sendingOption != null -> "Sending \"$sendingOption\"…"
            sentOptions.any { it in post.options } -> "Sent ✓ — tap Reply to add more"
            else -> "Tap an option, or Reply to type your own answer"
        }
        Text(status, fontSize = 11.sp, color = MiniColors.Muted)
    } else {
        Text("Tap Reply to answer ${post.bot.ifBlank { "the bot" }}", fontSize = 11.sp, color = MiniColors.Muted)
    }
}

@Composable
private fun SpeakingIcon() {
    val t = rememberInfiniteTransition(label = "speak")
    val a by t.animateFloat(0.4f, 1f, infiniteRepeatable(tween(500), RepeatMode.Reverse), label = "a")
    Icon(Icons.Filled.Stop, null, Modifier.size(18.dp).alpha(a), tint = MiniColors.Teal)
}

@Composable
private fun AttachmentBadge(icon: androidx.compose.ui.graphics.vector.ImageVector, label: String, onClick: () -> Unit) {
    Row(
        Modifier.clip(RoundedCornerShape(10.dp)).background(MaterialTheme.colorScheme.surfaceContainerHighest)
            .clickable(onClick = onClick).padding(horizontal = 8.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, Modifier.size(14.dp), tint = MiniColors.Teal)
        Spacer(Modifier.width(4.dp))
        Text(label, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 220.dp))
    }
}

@Composable
private fun ChatAttachment(config: PairingConfig, store: PairingStore, cache: LruCache<String, Bitmap>,
                           file: Attachment, onPreview: () -> Unit) {
    val context = LocalContext.current
    if (!file.image) {
        val scope = rememberCoroutineScope()
        AttachmentBadge(Icons.Filled.AttachFile, "${file.name} · ${humanSize(file.size)}") {
            // General files (PDF, text, zip, documents): download from the PC, then share.
            scope.launch {
                try {
                    val bytes = withContext(Dispatchers.Main.immediate) {
                        withContext(Dispatchers.IO) {
                            TeamApi(config).withFallback(config, store) { api, _ -> api.downloadFile(file.id) }
                        }
                    }
                    shareBytes(context, file.name, "application/octet-stream", bytes)
                } catch (e: Exception) {
                    if (e is kotlinx.coroutines.CancellationException) throw e
                    Toast.makeText(context, "Couldn't download ${file.name}: " + OwnerParser.message(e), Toast.LENGTH_LONG).show()
                }
            }
        }
        return
    }
    var bitmap by remember(cache, file.id) { mutableStateOf(cache.get(file.id)) }
    var failed by remember(cache, file.id) { mutableStateOf(false) }
    LaunchedEffect(cache, file.id) {
        if (bitmap != null) return@LaunchedEffect
        try {
            val thumb = withContext(Dispatchers.Main.immediate) {
                withContext(Dispatchers.IO) {
                    val bytes = TeamApi(config).withFallback(config, store) { api, _ -> api.fetchFile(file.id) }
                    requireNotNull(decodeSampled(bytes, 384))
                }
            }
            cache.put(file.id, thumb)
            bitmap = thumb
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            failed = true
        }
    }
    Box(Modifier.size(112.dp).clip(RoundedCornerShape(10.dp)).clickable(onClick = onPreview),
        contentAlignment = Alignment.Center) {
        val image = bitmap
        when {
            image != null -> Image(image.asImageBitmap(), file.name, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            failed -> Text(file.name, maxLines = 2)
            else -> CircularProgressIndicator()
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun MineCard(item: FeedItem.Mine, attachment: @Composable (Attachment) -> Unit) {
    val m = item.message
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) {
        Surface(
            shape = RoundedCornerShape(topStart = 18.dp, topEnd = 4.dp, bottomEnd = 18.dp, bottomStart = 18.dp),
            color = MaterialTheme.colorScheme.primaryContainer,
            modifier = Modifier.fillMaxWidth(0.86f),
        ) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("You → ", fontSize = 12.sp, color = MiniColors.Muted)
                    BotPill(m.bot)
                    Spacer(Modifier.weight(1f))
                    StatusBadge(m.status)
                }
                item.quote?.let { QuoteBox(it) }
                if (m.text.isNotBlank()) LinkifiedText(m.text)
                if (m.files.isNotEmpty()) {
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        m.files.forEach { attachment(it) }
                    }
                }
                Text(TimeFormat.relative(m.at), fontSize = 11.sp, color = MiniColors.Muted, modifier = Modifier.align(Alignment.End))
            }
        }
    }
}

@Composable
private fun StatusBadge(status: String) {
    val (color, label) = when (status.lowercase()) {
        "pending", "queued" -> MiniColors.Warn to status
        "delivered", "running", "read" -> MiniColors.Teal to status
        "replied", "done" -> MiniColors.Good to status
        "failed", "error" -> MiniColors.Bad to status
        else -> MiniColors.Muted to status
    }
    Text(
        label, fontSize = 10.sp, fontWeight = FontWeight.Bold, color = color,
        modifier = Modifier.border(1.dp, color.copy(alpha = 0.6f), RoundedCornerShape(50)).padding(horizontal = 7.dp, vertical = 2.dp),
    )
}

@Composable
private fun Composer(
    bots: List<String>,
    showBotPicker: Boolean,
    selectedBot: String?,
    onBotSelected: (String) -> Unit,
    replyTo: TeamPost?,
    onCancelReply: () -> Unit,
    pictures: List<Selection>,
    onRemove: (Selection) -> Unit,
    onPick: () -> Unit,
    draft: String,
    onDraft: (String) -> Unit,
    sending: Boolean,
    enabled: Boolean,
    onSend: () -> Unit,
) {
    Surface(color = MaterialTheme.colorScheme.surface, modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.navigationBarsPadding().imePadding().padding(horizontal = 10.dp, vertical = 8.dp)) {
            AnimatedVisibility(replyTo != null) {
                replyTo?.let { r ->
                    Row(
                        Modifier.fillMaxWidth().padding(bottom = 6.dp).clip(RoundedCornerShape(10.dp))
                            .background(MaterialTheme.colorScheme.surfaceContainerHighest).padding(start = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(Icons.AutoMirrored.Filled.Reply, null, Modifier.size(16.dp), tint = botColor(r.bot))
                        Spacer(Modifier.width(6.dp))
                        Text(
                            "Replying to ${r.bot}: ${(r.question?.takeIf { r.needsYou } ?: r.text).replace('\n', ' ')}",
                            fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
                        )
                        IconButton(onClick = onCancelReply) { Icon(Icons.Filled.Close, "Cancel reply", Modifier.size(18.dp)) }
                    }
                }
            }
            if (showBotPicker && bots.isNotEmpty()) {
                var open by remember { mutableStateOf(false) }
                Box(Modifier.padding(bottom = 6.dp)) {
                    Row(
                        Modifier.clip(RoundedCornerShape(50)).background(MaterialTheme.colorScheme.surfaceContainerHighest)
                            .clickable { open = true }.padding(start = 10.dp, end = 4.dp, top = 4.dp, bottom = 4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("To ", fontSize = 12.sp, color = MiniColors.Muted)
                        Text(selectedBot ?: "choose bot", fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                            color = selectedBot?.let { botColor(it) } ?: MiniColors.Muted)
                        Icon(Icons.Filled.ArrowDropDown, "Choose bot", Modifier.size(20.dp))
                    }
                    DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                        bots.forEach { b ->
                            DropdownMenuItem(
                                text = { Text(b) },
                                leadingIcon = { Box(Modifier.size(10.dp).background(botColor(b), CircleShape)) },
                                onClick = { onBotSelected(b); open = false },
                            )
                        }
                    }
                }
            }
            if (pictures.isNotEmpty()) {
                LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    items(pictures) { selected ->
                        Box(Modifier.size(72.dp).clip(RoundedCornerShape(10.dp))) {
                            Image(selected.thumbnail.asImageBitmap(), "Selected picture", Modifier.fillMaxSize(),
                                contentScale = ContentScale.Crop)
                            IconButton(enabled = !sending, onClick = { onRemove(selected) },
                                modifier = Modifier.align(Alignment.TopEnd).background(Color.Black.copy(alpha = .6f), CircleShape)) {
                                Icon(Icons.Filled.Close, "Remove picture", tint = Color.White)
                            }
                        }
                    }
                }
            }
            val canSend = enabled && (draft.isNotBlank() || pictures.isNotEmpty())
            Row(verticalAlignment = Alignment.CenterVertically) {
                IconButton(enabled = enabled && !sending && pictures.size < MAX_IMAGES, onClick = onPick) {
                    Icon(Icons.Filled.Image, "Attach picture")
                }
                OutlinedTextField(
                    value = draft,
                    onValueChange = onDraft,
                    placeholder = { Text(selectedBot?.let { "Message $it…" } ?: "Message…") },
                    enabled = enabled && !sending,
                    maxLines = 5,
                    shape = RoundedCornerShape(22.dp),
                    colors = OutlinedTextFieldDefaults.colors(
                        unfocusedBorderColor = MaterialTheme.colorScheme.outline,
                        focusedBorderColor = MiniColors.Purple,
                    ),
                    modifier = Modifier.weight(1f),
                )
                Spacer(Modifier.width(6.dp))
                MicButton(enabled = enabled && !sending) { heard ->
                    onDraft(if (draft.isBlank()) heard else draft.trimEnd() + " " + heard)
                }
                Spacer(Modifier.width(4.dp))
                Box(
                    Modifier.size(48.dp).clip(CircleShape)
                        .background(if (canSend) MiniColors.Purple else MaterialTheme.colorScheme.surfaceContainerHighest)
                        .clickable(enabled = canSend && !sending, onClick = onSend),
                    contentAlignment = Alignment.Center,
                ) {
                    if (sending) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp, color = Color.White)
                    else Icon(Icons.AutoMirrored.Filled.Send, "Send", tint = Color.White)
                }
            }
        }
    }
}

/** Hold to talk (SpeechRecognizer). Falls back to the system speech dialog when unavailable. */
@Composable
private fun MicButton(enabled: Boolean, onResult: (String) -> Unit) {
    val context = LocalContext.current
    var listening by remember { mutableStateOf(false) }
    val available = remember { SpeechRecognizer.isRecognitionAvailable(context) }
    val recognizer = remember { if (available) SpeechRecognizer.createSpeechRecognizer(context) else null }
    DisposableEffect(recognizer) { onDispose { recognizer?.destroy() } }

    val intentLauncher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { res ->
        res.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull()?.let(onResult)
    }
    val permLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        if (ok) Toast.makeText(context, "Hold the mic and speak", Toast.LENGTH_SHORT).show()
        else Toast.makeText(context, "Microphone permission is needed for voice input", Toast.LENGTH_SHORT).show()
    }

    fun recognizeIntent() = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
        .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
        .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, false)
        .putExtra(RecognizerIntent.EXTRA_PROMPT, "Speak to your team")

    DisposableEffect(recognizer) {
        recognizer?.setRecognitionListener(object : RecognitionListener {
            override fun onReadyForSpeech(params: Bundle?) {}
            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(rmsdB: Float) {}
            override fun onBufferReceived(buffer: ByteArray?) {}
            override fun onEndOfSpeech() {}
            override fun onPartialResults(partialResults: Bundle?) {}
            override fun onEvent(eventType: Int, params: Bundle?) {}
            override fun onError(error: Int) {
                listening = false
                if (error == SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS) permLauncher.launch(Manifest.permission.RECORD_AUDIO)
            }
            override fun onResults(results: Bundle?) {
                listening = false
                results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
                    ?.takeIf { it.isNotBlank() }?.let(onResult)
            }
        })
        onDispose { }
    }

    val pulse = rememberInfiniteTransition(label = "mic")
    val scale by pulse.animateFloat(1f, 1.15f, infiniteRepeatable(tween(450), RepeatMode.Reverse), label = "s")

    Box(
        Modifier.size(48.dp)
            .clip(CircleShape)
            .background(if (listening) MiniColors.Teal else MaterialTheme.colorScheme.surfaceContainerHighest)
            .pointerInput(enabled, recognizer) {
                if (!enabled) return@pointerInput
                detectTapGestures(
                    onPress = {
                        if (recognizer == null) {
                            runCatching { intentLauncher.launch(recognizeIntent()) }
                                .onFailure { Toast.makeText(context, "No speech recognition on this device", Toast.LENGTH_SHORT).show() }
                            return@detectTapGestures
                        }
                        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                            permLauncher.launch(Manifest.permission.RECORD_AUDIO)
                            return@detectTapGestures
                        }
                        MiniVoicePlayer.stop()
                        listening = true
                        recognizer.startListening(recognizeIntent())
                        val released = tryAwaitRelease()
                        if (released) recognizer.stopListening() else { recognizer.cancel(); listening = false }
                    },
                )
            },
        contentAlignment = Alignment.Center,
    ) {
        Icon(
            Icons.Filled.Mic, if (listening) "Listening — release to finish" else "Hold to talk",
            tint = if (listening) Color.Black else if (enabled) MaterialTheme.colorScheme.onSurface else MiniColors.Muted,
            modifier = Modifier.size(if (listening) (22 * scale).dp else 22.dp),
        )
    }
}

@Composable
private fun ImagePreviewDialog(config: PairingConfig, attachment: Attachment, onDismiss: () -> Unit) {
    val dialogContext = LocalContext.current
    val store = remember { PairingStore(dialogContext) }
    var bitmap by remember { mutableStateOf<Bitmap?>(null) }
    var failed by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(attachment.id) {
        try {
            val decoded = withContext(Dispatchers.Main.immediate) {
                val bytes = TeamApi(config).withFallback(config, store) { api, _ -> api.fetchFile(attachment.id) }
                withContext(Dispatchers.IO) { decodeSampled(bytes, 2048) }
            }
            bitmap = decoded
            if (bitmap == null) failed = "Couldn't decode image"
        } catch (e: Exception) {
            if (e is kotlinx.coroutines.CancellationException) throw e
            failed = TeamApi.describe(e, config.host)
        }
    }
    Dialog(onDismissRequest = onDismiss, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Box(
            Modifier.fillMaxSize().background(Color(0xEE000000)).clickable(onClick = onDismiss),
            contentAlignment = Alignment.Center,
        ) {
            val b = bitmap
            when {
                b != null -> Image(b.asImageBitmap(), attachment.name, contentScale = ContentScale.Fit, modifier = Modifier.fillMaxWidth().padding(12.dp))
                failed != null -> Text(failed!!, color = Color.White, modifier = Modifier.padding(24.dp))
                else -> CircularProgressIndicator()
            }
            Text(
                attachment.name, color = Color.White, fontSize = 13.sp,
                modifier = Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(16.dp),
            )
            IconButton(onClick = onDismiss, modifier = Modifier.align(Alignment.TopEnd).padding(top = 32.dp, end = 8.dp)) {
                Icon(Icons.Filled.Close, "Close", tint = Color.White)
            }
        }
    }
}

private fun decodeSampled(bytes: ByteArray, maxDim: Int): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
    var sample = 1
    while (bounds.outWidth / sample > maxDim || bounds.outHeight / sample > maxDim) sample *= 2
    return BitmapFactory.decodeByteArray(bytes, 0, bytes.size, BitmapFactory.Options().apply { inSampleSize = sample })
}

private fun humanSize(bytes: Long): String = when {
    bytes <= 0 -> "file"
    bytes < 1024 -> "$bytes B"
    bytes < 1024 * 1024 -> "${bytes / 1024} KB"
    else -> String.format(java.util.Locale.US, "%.1f MB", bytes / 1048576.0)
}
