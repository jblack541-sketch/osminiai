package org.osminiai.mini

import android.Manifest
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Chat
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Build
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.ContentPaste
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Layers
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Visibility
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val shared = intent?.getStringExtra(Intent.EXTRA_TEXT) ?: intent?.dataString
        val initialInvite = shared?.takeIf { it.contains(InviteParser.PREFIX, ignoreCase = true) }
            ?.let { it.substring(it.indexOf(InviteParser.PREFIX, ignoreCase = true)) }
        setContent { MiniTheme { MiniRootScreen(initialInvite) } }
    }
}

private sealed class ConnStatus {
    data object Idle : ConnStatus()
    data object Testing : ConnStatus()
    data class Ok(val text: String) : ConnStatus()
    data class Fail(val text: String) : ConnStatus()
}

@Composable
private fun MiniRootScreen(initialInvite: String?) {
    val context = LocalContext.current
    val store = remember { PairingStore(context) }
    val scope = rememberCoroutineScope()

    var config by remember { mutableStateOf(store.load()) }
    var showPairing by remember { mutableStateOf(store.load() == null || !initialInvite.isNullOrBlank()) }
    var invite by remember { mutableStateOf(initialInvite.orEmpty()) }
    var inviteError by remember { mutableStateOf<String?>(null) }
    var manualOpen by remember { mutableStateOf(false) }
    var manualHost by remember { mutableStateOf(config?.host.orEmpty()) }
    var manualToken by remember { mutableStateOf("") }
    var status by remember { mutableStateOf<ConnStatus>(ConnStatus.Idle) }
    var selectedTab by remember { mutableIntStateOf(0) }

    var agents by remember { mutableStateOf<List<UnifiedAgent>>(emptyList()) }
    var hiddenPrivateCount by remember { mutableIntStateOf(0) }
    var watchItems by remember { mutableStateOf<List<WatchItem>>(emptyList()) }
    var homeError by remember { mutableStateOf<String?>(null) }

    var overlayGranted by remember { mutableStateOf(Settings.canDrawOverlays(context)) }
    var notifGranted by remember { mutableStateOf(Notifications.canPost(context)) }
    var autoRead by remember { mutableStateOf(store.autoRead) }
    val pinned by MiniState.overlayRunning.collectAsState()

    LifecycleResumeEffect(Unit) {
        overlayGranted = Settings.canDrawOverlays(context)
        notifGranted = Notifications.canPost(context)
        onPauseOrDispose { }
    }

    suspend fun refreshHome() {
        val cfg = store.load() ?: return
        try {
            var usedHost = cfg.host
            val unified = withContext(Dispatchers.Main.immediate) {
                TeamApi(cfg).withFallback(cfg, store) { api, host ->
                    usedHost = host
                    api.fetchUnifiedAgents()
                }
            }
            agents = unified.agents
            hiddenPrivateCount = unified.privateAgentsHidden
            if (selectedTab == 1) {
                watchItems = withContext(Dispatchers.Main.immediate) {
                    TeamApi(cfg).withFallback(cfg, store) { api, _ -> api.fetchWatch() }
                }
            }
            MiniState.connection.value = Connection.CONNECTED
            status = ConnStatus.Ok("Connected to $usedHost")
            homeError = null
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            homeError = OwnerParser.message(e)
        }
    }

    fun testConnection(switchToHomeOnSuccess: Boolean = false) {
        val cfg = store.load() ?: run {
            status = ConnStatus.Fail("Pair first: scan the QR code or paste an invite.")
            return
        }
        status = ConnStatus.Testing
        scope.launch {
            try {
                var usedHost = cfg.host
                val unified = withContext(Dispatchers.Main.immediate) {
                    TeamApi(cfg).withFallback(cfg, store) { api, host ->
                        usedHost = host
                        api.fetchUnifiedAgents()
                    }
                }
                config = store.load()
                agents = unified.agents
                hiddenPrivateCount = unified.privateAgentsHidden
                MiniState.connection.value = Connection.CONNECTED
                val n = unified.agents.size
                status = ConnStatus.Ok("Connected to $usedHost · $n agent${if (n == 1) "" else "s"}")
                if (switchToHomeOnSuccess) {
                    showPairing = false
                }
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                MiniState.connection.value = Connection.ERROR
                status = ConnStatus.Fail(TeamApi.describe(e, cfg.host))
            }
        }
    }

    fun applyInvite(code: String) {
        when (val r = InviteParser.parse(code)) {
            is InviteResult.Success -> {
                store.save(r.config)
                config = r.config
                manualHost = r.config.host
                inviteError = null
                invite = ""
                testConnection(switchToHomeOnSuccess = false)
            }
            is InviteResult.Failure -> inviteError = r.message
        }
    }

    val scanLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        result.contents?.let { applyInvite(it) }
    }
    val notifLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        notifGranted = Notifications.canPost(context)
        if (!it) context.startActivity(
            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
        )
    }

    LaunchedEffect(showPairing, selectedTab, config?.host) {
        if (!showPairing && config != null) {
            while (true) {
                refreshHome()
                delay(4000)
            }
        }
    }

    if (showPairing || config == null) {
        PairingView(
            hasSavedConfig = config != null,
            invite = invite,
            onInviteChange = { invite = it; inviteError = null },
            inviteError = inviteError,
            status = status,
            manualOpen = manualOpen,
            onToggleManual = { manualOpen = !manualOpen },
            manualHost = manualHost,
            onManualHost = { manualHost = it },
            manualToken = manualToken,
            onManualToken = { manualToken = it },
            onScanQr = {
                scanLauncher.launch(ScanOptions().apply {
                    setPrompt("Scan the QR code from OSminiAI on your PC")
                    setBeepEnabled(false)
                    setOrientationLocked(true)
                    setCaptureActivity(PortraitCaptureActivity::class.java)
                })
            },
            onPaste = {
                val cm = context.getSystemService(ClipboardManager::class.java)
                val clip = cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString().orEmpty()
                if (clip.isNotBlank()) invite = clip
            },
            onPair = { applyInvite(invite) },
            onSaveManual = {
                val h = manualHost.trim()
                val t = manualToken.trim()
                if (h.isNotEmpty() && t.isNotEmpty()) {
                    val cfg = PairingConfig(h, t)
                    store.save(cfg)
                    config = cfg
                    testConnection(switchToHomeOnSuccess = false)
                }
            },
            onOpenHome = { showPairing = false },
        )
        return
    }

    // Paired Home — Grok Bot mobile style: compact header + 3-tab bottom bar (Agents, Watch, Tools)
    Scaffold(
        containerColor = MiniColors.Background,
        topBar = {
            Surface(color = MiniColors.Surface) {
                Row(
                    Modifier
                        .fillMaxWidth()
                        .safeDrawingPadding()
                        .padding(horizontal = 14.dp, vertical = 10.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    MiniAvatar(34.dp)
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Text("Mini", color = MiniColors.Text, fontWeight = FontWeight.Bold, fontSize = 18.sp)
                        val sub = when (val s = status) {
                            is ConnStatus.Ok -> s.text
                            is ConnStatus.Fail -> s.text
                            is ConnStatus.Testing -> "Connecting…"
                            ConnStatus.Idle -> "Connected to ${config?.host.orEmpty()}"
                        }
                        Text(sub, color = MiniColors.Muted, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                    IconButton(onClick = { scope.launch { refreshHome() } }) {
                        Icon(Icons.Filled.Refresh, contentDescription = "Refresh", tint = MiniColors.Muted)
                    }
                    IconButton(onClick = {
                        if (!overlayGranted) {
                            context.startActivity(
                                Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + context.packageName))
                            )
                        } else if (pinned) {
                            MiniOverlayService.stop(context)
                        } else {
                            MiniOverlayService.start(context)
                        }
                    }) {
                        Icon(
                            Icons.Filled.PushPin,
                            contentDescription = "Floating bubble",
                            tint = if (pinned) MiniColors.Teal else MiniColors.Muted,
                        )
                    }
                }
            }
        },
        bottomBar = {
            NavigationBar(containerColor = MiniColors.Surface, tonalElevation = 0.dp) {
                NavigationBarItem(
                    selected = selectedTab == 0,
                    onClick = { selectedTab = 0 },
                    icon = { Icon(Icons.AutoMirrored.Filled.Chat, contentDescription = "Agents") },
                    label = { Text("Agents", fontSize = 11.sp) },
                    modifier = Modifier.testTag("nav_agents"),
                    colors = NavigationBarItemDefaults.colors(
                        selectedIconColor = MiniColors.Purple,
                        selectedTextColor = MiniColors.Purple,
                        indicatorColor = MiniColors.SurfaceHigh,
                        unselectedIconColor = MiniColors.Muted,
                        unselectedTextColor = MiniColors.Muted,
                    ),
                )
                NavigationBarItem(
                    selected = selectedTab == 1,
                    onClick = { selectedTab = 1 },
                    icon = { Icon(Icons.Filled.Visibility, contentDescription = "Watch") },
                    label = { Text("Watch", fontSize = 11.sp) },
                    modifier = Modifier.testTag("nav_watch"),
                    colors = NavigationBarItemDefaults.colors(
                        selectedIconColor = MiniColors.Purple,
                        selectedTextColor = MiniColors.Purple,
                        indicatorColor = MiniColors.SurfaceHigh,
                        unselectedIconColor = MiniColors.Muted,
                        unselectedTextColor = MiniColors.Muted,
                    ),
                )
                NavigationBarItem(
                    selected = selectedTab == 2,
                    onClick = { selectedTab = 2 },
                    icon = { Icon(Icons.Filled.Build, contentDescription = "Tools") },
                    label = { Text("Tools", fontSize = 11.sp) },
                    modifier = Modifier.testTag("nav_tools"),
                    colors = NavigationBarItemDefaults.colors(
                        selectedIconColor = MiniColors.Purple,
                        selectedTextColor = MiniColors.Purple,
                        indicatorColor = MiniColors.SurfaceHigh,
                        unselectedIconColor = MiniColors.Muted,
                        unselectedTextColor = MiniColors.Muted,
                    ),
                )
            }
        },
    ) { pad ->
        Box(Modifier.fillMaxSize().padding(pad)) {
            when (selectedTab) {
                0 -> AgentsHomeTab(
                    agents = agents,
                    hiddenPrivateCount = hiddenPrivateCount,
                    error = homeError,
                    onOpenAgent = { ag ->
                        context.startActivity(
                            Intent(context, MiniChatActivity::class.java)
                                .putExtra(MiniChatActivity.EXTRA_AGENT_ID, ag.id)
                                .putExtra(MiniChatActivity.EXTRA_AGENT_KIND, ag.kind)
                                .putExtra(MiniChatActivity.EXTRA_AGENT_NAME, ag.name)
                        )
                    },
                )
                1 -> WatchHomeTab(
                    items = watchItems,
                    onOpenAgent = { item ->
                        if (item.kind == UnifiedAgent.KIND_BUILTIN || item.kind == UnifiedAgent.KIND_TEAM) {
                            context.startActivity(
                                Intent(context, MiniChatActivity::class.java)
                                    .putExtra(MiniChatActivity.EXTRA_AGENT_ID, item.id)
                                    .putExtra(MiniChatActivity.EXTRA_AGENT_KIND, item.kind)
                                    .putExtra(MiniChatActivity.EXTRA_AGENT_NAME, item.name)
                            )
                        } else {
                            context.startActivity(
                                Intent(context, OwnerActivity::class.java).putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_AGENTS)
                            )
                        }
                    },
                    onManageAgents = {
                        context.startActivity(
                            Intent(context, OwnerActivity::class.java).putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_AGENTS)
                        )
                    },
                )
                else -> ToolsHomeTab(
                    overlayGranted = overlayGranted,
                    pinned = pinned,
                    notifGranted = notifGranted,
                    autoRead = autoRead,
                    onToggleBubble = {
                        if (!overlayGranted) {
                            context.startActivity(
                                Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:" + context.packageName))
                            )
                        } else if (pinned) {
                            MiniOverlayService.stop(context)
                        } else {
                            MiniOverlayService.start(context)
                        }
                    },
                    onRequestNotif = {
                        if (Build.VERSION.SDK_INT >= 33) notifLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                    },
                    onToggleAutoRead = { on -> autoRead = on; store.autoRead = on },
                    onTestVoice = { MiniVoicePlayer.speak("Mini voice is ready.") },
                    onOpenOwnerTab = { tab ->
                        context.startActivity(
                            Intent(context, OwnerActivity::class.java).putExtra(OwnerActivity.EXTRA_TAB, tab)
                        )
                    },
                    onOpenPairing = { showPairing = true },
                )
            }
        }
    }
}

@Composable
private fun AgentsHomeTab(
    agents: List<UnifiedAgent>,
    hiddenPrivateCount: Int,
    error: String?,
    onOpenAgent: (UnifiedAgent) -> Unit,
) {
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (error != null) {
            item {
                Surface(color = MiniColors.Bad.copy(alpha = 0.14f), shape = RoundedCornerShape(12.dp), modifier = Modifier.fillMaxWidth()) {
                    Text(error, color = MiniColors.Bad, fontSize = 12.sp, modifier = Modifier.padding(12.dp))
                }
            }
        }
        if (agents.isEmpty() && error == null) {
            item {
                Column(Modifier.fillMaxWidth().padding(vertical = 40.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp, color = MiniColors.Purple)
                    Spacer(Modifier.height(10.dp))
                    Text("Loading your agents…", color = MiniColors.Muted, fontSize = 13.sp)
                }
            }
        }
        items(agents, key = { it.kind + ":" + it.id }) { ag ->
            val cardBg = if (ag.needsYou) MiniColors.AmberSurface else MiniColors.Surface
            val border = if (ag.needsYou) MiniColors.Amber.copy(alpha = 0.6f) else MiniColors.Outline.copy(alpha = 0.5f)
            Surface(
                color = cardBg,
                shape = RoundedCornerShape(14.dp),
                border = androidx.compose.foundation.BorderStroke(1.dp, border),
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .clickable { onOpenAgent(ag) }
                    .testTag("agent_row_" + ag.name),
            ) {
                Row(Modifier.padding(horizontal = 12.dp, vertical = 11.dp), verticalAlignment = Alignment.CenterVertically) {
                    AgentAvatar(name = ag.name, status = ag.status, size = 44.dp)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(
                                ag.name,
                                color = MiniColors.Text,
                                fontWeight = FontWeight.SemiBold,
                                fontSize = 15.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                modifier = Modifier.weight(1f, fill = false),
                            )
                            Surface(
                                color = MiniColors.SurfaceHigh,
                                shape = RoundedCornerShape(6.dp),
                            ) {
                                Text(
                                    if (ag.isTeam) "Connected" else if (ag.isPrivate) "Private" else "Built-in",
                                    color = if (ag.isTeam) MiniColors.Teal else MiniColors.Muted,
                                    fontSize = 10.sp,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                                )
                            }
                        }
                        Text(
                            ag.lastLine.ifBlank { ag.description.ifBlank { "Tap to start chatting" } },
                            color = MiniColors.Muted,
                            fontSize = 12.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    if (ag.needsYou) {
                        Spacer(Modifier.width(8.dp))
                        Surface(color = MiniColors.Amber.copy(alpha = 0.2f), shape = RoundedCornerShape(8.dp)) {
                            Text(
                                "Needs you",
                                color = MiniColors.Amber,
                                fontSize = 10.sp,
                                fontWeight = FontWeight.SemiBold,
                                modifier = Modifier.padding(horizontal = 7.dp, vertical = 3.dp),
                            )
                        }
                    }
                }
            }
        }
        if (hiddenPrivateCount > 0) {
            item {
                Text(
                    "$hiddenPrivateCount private agent${if (hiddenPrivateCount == 1) "" else "s"} stay on your PC until phone control is turned on.",
                    color = MiniColors.Muted,
                    fontSize = 11.sp,
                    modifier = Modifier.padding(horizontal = 4.dp, vertical = 6.dp),
                )
            }
        }
    }
}

@Composable
private fun WatchHomeTab(
    items: List<WatchItem>,
    onOpenAgent: (WatchItem) -> Unit,
    onManageAgents: () -> Unit,
) {
    LazyColumn(
        modifier = Modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("What agents are doing", color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
                    Text("Live status across your PC", color = MiniColors.Muted, fontSize = 12.sp)
                }
                FilledTonalButton(onClick = onManageAgents) {
                    Icon(Icons.Filled.PlayArrow, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.width(4.dp))
                    Text("Start / Stop", fontSize = 12.sp)
                }
            }
        }
        items(items, key = { it.kind + ":" + it.id }) { item ->
            Surface(
                color = if (item.needsAttention) MiniColors.AmberSurface else MiniColors.Surface,
                shape = RoundedCornerShape(14.dp),
                border = androidx.compose.foundation.BorderStroke(
                    1.dp,
                    if (item.needsAttention) MiniColors.Amber.copy(alpha = 0.6f) else MiniColors.Outline.copy(alpha = 0.5f),
                ),
                modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(14.dp)).clickable { onOpenAgent(item) },
            ) {
                Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    AgentAvatar(name = item.name, status = item.status, size = 38.dp)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(item.name, color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 14.sp)
                            Text(
                                when (item.status) { "working" -> "Working"; "needs_you" -> "Needs you"; else -> "Ready" },
                                color = statusDotColor(item.status),
                                fontSize = 11.sp,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        Text(item.currentStep, color = MiniColors.Muted, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    }
                }
            }
        }
    }
}

@Composable
private fun ToolsHomeTab(
    overlayGranted: Boolean,
    pinned: Boolean,
    notifGranted: Boolean,
    autoRead: Boolean,
    onToggleBubble: () -> Unit,
    onRequestNotif: () -> Unit,
    onToggleAutoRead: (Boolean) -> Unit,
    onTestVoice: () -> Unit,
    onOpenOwnerTab: (Int) -> Unit,
    onOpenPairing: () -> Unit,
) {
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("Owner controls", color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 15.sp)
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ToolQuickCard("Files", Icons.Filled.Folder, Modifier.weight(1f)) { onOpenOwnerTab(OwnerActivity.TAB_FILES) }
            ToolQuickCard("Approvals", Icons.Filled.CheckCircle, Modifier.weight(1f)) { onOpenOwnerTab(OwnerActivity.TAB_APPROVALS) }
            ToolQuickCard("Run / Stop", Icons.Filled.PlayArrow, Modifier.weight(1f)) { onOpenOwnerTab(OwnerActivity.TAB_AGENTS) }
        }
        HorizontalDivider(color = MiniColors.Outline.copy(alpha = 0.5f))
        Text("Phone features", color = MiniColors.Text, fontWeight = FontWeight.SemiBold, fontSize = 15.sp)
        Surface(color = MiniColors.Surface, shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Filled.Layers, contentDescription = null, tint = MiniColors.Teal)
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Text("Floating Mini bubble", color = MiniColors.Text, fontSize = 14.sp)
                        Text(if (overlayGranted) "Keep Mini on top of other apps" else "Needs overlay permission", color = MiniColors.Muted, fontSize = 11.sp)
                    }
                    Switch(checked = pinned, onCheckedChange = { onToggleBubble() })
                }
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.AutoMirrored.Filled.VolumeUp, contentDescription = null, tint = MiniColors.Purple)
                    Spacer(Modifier.width(10.dp))
                    Column(Modifier.weight(1f)) {
                        Text("Read replies aloud", color = MiniColors.Text, fontSize = 14.sp)
                        Text("Speak new agent replies automatically", color = MiniColors.Muted, fontSize = 11.sp)
                    }
                    Switch(checked = autoRead, onCheckedChange = onToggleAutoRead)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = onTestVoice, modifier = Modifier.weight(1f)) { Text("Test voice", fontSize = 12.sp) }
                    if (!notifGranted) {
                        OutlinedButton(onClick = onRequestNotif, modifier = Modifier.weight(1f)) {
                            Icon(Icons.Filled.Notifications, contentDescription = null, modifier = Modifier.size(14.dp))
                            Spacer(Modifier.width(4.dp))
                            Text("Notifications", fontSize = 12.sp)
                        }
                    }
                }
            }
        }
        OutlinedButton(onClick = onOpenPairing, modifier = Modifier.fillMaxWidth()) {
            Icon(Icons.Filled.QrCodeScanner, contentDescription = null, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(8.dp))
            Text("Pair or change PC connection")
        }
    }
}

@Composable
private fun ToolQuickCard(label: String, icon: androidx.compose.ui.graphics.vector.ImageVector, modifier: Modifier, onClick: () -> Unit) {
    Surface(
        color = MiniColors.Surface,
        shape = RoundedCornerShape(14.dp),
        border = androidx.compose.foundation.BorderStroke(1.dp, MiniColors.Outline.copy(alpha = 0.5f)),
        modifier = modifier.clip(RoundedCornerShape(14.dp)).clickable(onClick = onClick),
    ) {
        Column(Modifier.padding(vertical = 14.dp, horizontal = 8.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            Icon(icon, contentDescription = label, tint = MiniColors.Purple, modifier = Modifier.size(22.dp))
            Spacer(Modifier.height(6.dp))
            Text(label, color = MiniColors.Text, fontSize = 12.sp, fontWeight = FontWeight.Medium)
        }
    }
}

@Composable
private fun PairingView(
    hasSavedConfig: Boolean,
    invite: String,
    onInviteChange: (String) -> Unit,
    inviteError: String?,
    status: ConnStatus,
    manualOpen: Boolean,
    onToggleManual: () -> Unit,
    manualHost: String,
    onManualHost: (String) -> Unit,
    manualToken: String,
    onManualToken: (String) -> Unit,
    onScanQr: () -> Unit,
    onPaste: () -> Unit,
    onPair: () -> Unit,
    onSaveManual: () -> Unit,
    onOpenHome: () -> Unit,
) {
    Column(
        Modifier
            .fillMaxSize()
            .background(MiniColors.Background)
            .safeDrawingPadding()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 18.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            MiniAvatar(48.dp)
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text("Mini", color = MiniColors.Text, fontSize = 24.sp, fontWeight = FontWeight.Bold)
                Text("Pair with OSminiAI on your PC", color = MiniColors.Muted, fontSize = 13.sp)
            }
            if (hasSavedConfig) {
                TextButton(onClick = onOpenHome) { Text("Open agents") }
            }
        }
        Card(colors = CardDefaults.cardColors(containerColor = MiniColors.Surface), shape = RoundedCornerShape(16.dp)) {
            Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Button(onClick = onScanQr, modifier = Modifier.fillMaxWidth()) {
                    Icon(Icons.Filled.QrCodeScanner, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("Scan QR Code")
                }
                OutlinedTextField(
                    value = invite,
                    onValueChange = onInviteChange,
                    label = { Text("Paste Invite Code") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                    trailingIcon = {
                        IconButton(onClick = onPaste) {
                            Icon(Icons.Filled.ContentPaste, contentDescription = "Paste")
                        }
                    },
                )
                if (inviteError != null) {
                    Text(inviteError, color = MiniColors.Bad, fontSize = 12.sp)
                }
                Button(
                    onClick = onPair,
                    enabled = invite.isNotBlank(),
                    modifier = Modifier.fillMaxWidth(),
                    colors = ButtonDefaults.buttonColors(containerColor = MiniColors.Purple),
                ) { Text("Pair") }
                when (status) {
                    ConnStatus.Idle -> {}
                    ConnStatus.Testing -> Row(verticalAlignment = Alignment.CenterVertically) {
                        CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                        Spacer(Modifier.width(8.dp))
                        Text("Connecting…", color = MiniColors.Muted, fontSize = 13.sp)
                    }
                    is ConnStatus.Ok -> {
                        Text(status.text, color = MiniColors.Good, fontSize = 13.sp, fontWeight = FontWeight.Medium)
                        FilledTonalButton(onClick = onOpenHome, modifier = Modifier.fillMaxWidth()) {
                            Text("Open my agents")
                        }
                    }
                    is ConnStatus.Fail -> Text(status.text, color = MiniColors.Bad, fontSize = 12.sp)
                }
                TextButton(onClick = onToggleManual) {
                    Text(if (manualOpen) "Hide manual entry" else "Enter address & token manually")
                }
                if (manualOpen) {
                    OutlinedTextField(
                        value = manualHost,
                        onValueChange = onManualHost,
                        label = { Text("PC address (http://...)") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                    )
                    OutlinedTextField(
                        value = manualToken,
                        onValueChange = onManualToken,
                        label = { Text("Phone token") },
                        singleLine = true,
                        visualTransformation = PasswordVisualTransformation(),
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedButton(onClick = onSaveManual, modifier = Modifier.fillMaxWidth()) { Text("Save & Connect") }
                }
            }
        }
    }
}