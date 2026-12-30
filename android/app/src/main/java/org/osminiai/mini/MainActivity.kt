package org.osminiai.mini

import android.Manifest
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Chat
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.ContentPaste
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.Layers
import androidx.compose.material.icons.filled.NetworkCheck
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.PushPin
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.RadioButtonUnchecked
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val shared = intent?.getStringExtra(Intent.EXTRA_TEXT) ?: intent?.dataString
        val initialInvite = shared?.takeIf { it.contains(InviteParser.PREFIX, ignoreCase = true) }
            ?.let { it.substring(it.indexOf(InviteParser.PREFIX, ignoreCase = true)) }
        setContent { MiniTheme { SetupScreen(initialInvite) } }
    }
}

private sealed class ConnStatus {
    data object Idle : ConnStatus()
    data object Testing : ConnStatus()
    data class Ok(val text: String) : ConnStatus()
    data class Fail(val text: String) : ConnStatus()
}

@Composable
private fun SetupScreen(initialInvite: String?) {
    val context = LocalContext.current
    val store = remember { PairingStore(context) }
    val scope = rememberCoroutineScope()

    var config by remember { mutableStateOf(store.load()) }
    var invite by remember { mutableStateOf(initialInvite.orEmpty()) }
    var inviteError by remember { mutableStateOf<String?>(null) }
    var manualOpen by remember { mutableStateOf(false) }
    var manualHost by remember { mutableStateOf(config?.host.orEmpty()) }
    var manualToken by remember { mutableStateOf("") }
    var status by remember { mutableStateOf<ConnStatus>(ConnStatus.Idle) }
    var overlayGranted by remember { mutableStateOf(Settings.canDrawOverlays(context)) }
    var notifGranted by remember { mutableStateOf(Notifications.canPost(context)) }
    var autoRead by remember { mutableStateOf(store.autoRead) }
    var voiceResult by remember { mutableStateOf<String?>(null) }
    val pinned by MiniState.overlayRunning.collectAsState()
    val speaking by MiniVoicePlayer.speaking.collectAsState()

    LifecycleResumeEffect(Unit) {
        overlayGranted = Settings.canDrawOverlays(context)
        notifGranted = Notifications.canPost(context)
        onPauseOrDispose { }
    }

    fun testConnection() {
        val cfg = store.load() ?: run { status = ConnStatus.Fail("Pair first: scan the QR code or paste an invite."); return }
        status = ConnStatus.Testing
        scope.launch {
            try {
                var usedHost = cfg.host
                val chat = withContext(Dispatchers.Main.immediate) {
                    TeamApi(cfg).withFallback(cfg, store) { api, host ->
                        usedHost = host
                        api.fetchChat()
                    }
                }
                config = store.load()
                MiniState.latestChat.value = chat
                MiniState.connection.value = Connection.CONNECTED
                val n = chat.bots.size
                status = ConnStatus.Ok("Connected to $usedHost · $n bot${if (n == 1) "" else "s"}")
            } catch (e: Exception) {
                if (e is kotlinx.coroutines.CancellationException) throw e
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
                testConnection()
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

    Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
        Column(
            Modifier
                .fillMaxSize()
                .safeDrawingPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 18.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Header
            Row(verticalAlignment = Alignment.CenterVertically) {
                MiniAvatar(56.dp)
                Spacer(Modifier.width(14.dp))
                Column(Modifier.weight(1f)) {
                    Text("Mini", color = MiniColors.Text, fontSize = 26.sp, fontWeight = FontWeight.Bold)
                    Text(
                        config?.let { "Paired with ${it.host}" } ?: "Your OSminiAI companion — not paired yet",
                        color = MiniColors.Muted, fontSize = 13.sp,
                    )
                }
            }

            // Pairing
            SectionCard("Connect to your PC") {
                Text(
                    "On your PC open OSminiAI → Team → Phone, then scan the QR code or copy the invite.",
                    color = MiniColors.Muted, fontSize = 13.sp,
                )
                Button(
                    onClick = {
                        scanLauncher.launch(
                            ScanOptions()
                                .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                                .setPrompt("Scan the OSminiAI phone invite")
                                .setBeepEnabled(false)
                                .setOrientationLocked(false)
                                .setCaptureActivity(PortraitCaptureActivity::class.java)
                        )
                    },
                    modifier = Modifier.fillMaxWidth().height(52.dp),
                ) {
                    Icon(Icons.Filled.QrCodeScanner, null)
                    Spacer(Modifier.width(10.dp))
                    Text("Scan QR Code", fontSize = 16.sp)
                }
                OutlinedTextField(
                    value = invite,
                    onValueChange = { invite = it; inviteError = null },
                    label = { Text("Paste Invite Code") },
                    placeholder = { Text("osmphone1.…") },
                    isError = inviteError != null,
                    supportingText = inviteError?.let { { Text(it) } },
                    maxLines = 3,
                    textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                    trailingIcon = {
                        TextButton(onClick = {
                            val cm = context.getSystemService(ClipboardManager::class.java)
                            cm?.primaryClip?.getItemAt(0)?.coerceToText(context)?.toString()?.let { invite = it.trim() }
                        }) { Icon(Icons.Filled.ContentPaste, "Paste from clipboard") }
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
                Button(
                    onClick = { applyInvite(invite) },
                    enabled = invite.isNotBlank(),
                    modifier = Modifier.fillMaxWidth(),
                    colors = ButtonDefaults.buttonColors(containerColor = MiniColors.Teal, contentColor = Color(0xFF00201C)),
                ) { Text("Pair", fontWeight = FontWeight.SemiBold) }

                Row(
                    Modifier.fillMaxWidth().clickable { manualOpen = !manualOpen }.padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Manual Host & Token", Modifier.weight(1f), fontWeight = FontWeight.Medium)
                    Icon(if (manualOpen) Icons.Filled.ExpandLess else Icons.Filled.ExpandMore, null)
                }
                AnimatedVisibility(manualOpen) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(
                            value = manualHost, onValueChange = { manualHost = it },
                            label = { Text("Host URL") }, placeholder = { Text("http://100.x.x.x:7429") },
                            singleLine = true,
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                            modifier = Modifier.fillMaxWidth(),
                        )
                        OutlinedTextField(
                            value = manualToken, onValueChange = { manualToken = it },
                            label = { Text("Phone token") },
                            placeholder = { Text(if (config != null) "(unchanged)" else "token from the PC") },
                            singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            modifier = Modifier.fillMaxWidth(),
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            FilledTonalButton(onClick = {
                                val host = InviteParser.normalizeHost(manualHost)
                                val token = manualToken.trim().ifEmpty { config?.token.orEmpty() }
                                if (host == null) { status = ConnStatus.Fail("Enter a host like http://100.x.x.x:7429"); return@FilledTonalButton }
                                if (token.isEmpty()) { status = ConnStatus.Fail("Enter the phone token"); return@FilledTonalButton }
                                val cfg = PairingConfig(host, token)
                                store.save(cfg); config = cfg; manualHost = host; manualToken = ""
                                testConnection()
                            }) { Text("Save") }
                            if (config != null) OutlinedButton(onClick = {
                                MiniOverlayService.stop(context)
                                store.clear(); config = null; status = ConnStatus.Idle
                            }) { Text("Forget pairing") }
                        }
                    }
                }
                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    OutlinedButton(onClick = { testConnection() }, enabled = status != ConnStatus.Testing) {
                        Icon(Icons.Filled.NetworkCheck, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Test Connection")
                    }
                    Spacer(Modifier.width(12.dp))
                    if (status == ConnStatus.Testing) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                }
                when (val s = status) {
                    is ConnStatus.Ok -> StatusLine(MiniColors.Good, s.text)
                    is ConnStatus.Fail -> StatusLine(MiniColors.Bad, s.text)
                    else -> {}
                }
            }

            // Checklist
            SectionCard("Tailscale (built in)") {
                var enabled by remember { mutableStateOf(store.builtInTailnet) }
                var login by remember { mutableStateOf(false) }
                var message by remember { mutableStateOf("Off") }
                LifecycleResumeEffect(enabled) {
                    val poll = scope.launch {
                        while (enabled) {
                            try {
                                val info = Tailnet.status(context)
                                message = when (info.getString("state")) {
                                    "running" -> {
                                        login = false
                                        "Connected as " + info.optString("ip4")
                                    }
                                    "needs_login" -> {
                                        val url = info.optString("authUrl")
                                        if (login && url.startsWith("https://")) {
                                            login = false
                                            context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
                                        }
                                        if (url.isEmpty()) "Not signed in" else "Waiting for sign-in"
                                    }
                                    "error" -> info.optString("error")
                                    else -> "Starting…"
                                }
                            } catch (e: Exception) {
                                message = e.message ?: "Cannot load Tailscale"
                            }
                            kotlinx.coroutines.delay(1000)
                        }
                    }
                    onPauseOrDispose { poll.cancel() }
                }
                Text("No Tailscale app needed. Sign in with the same Tailscale account as your PC.")
                Text("Use built-in Tailscale when away from Wi-Fi")
                Switch(checked = enabled, onCheckedChange = {
                    enabled = it
                    store.builtInTailnet = it
                    if (!it) {
                        login = false
                        message = "Off"
                        runCatching { Tailnet.stop() }
                    }
                })
                Text(message)
                if (!message.startsWith("Connected as")) {
                    OutlinedButton(onClick = {
                        login = true
                        store.builtInTailnet = true
                        enabled = true
                    }) { Text("Sign in to Tailscale") }
                }
            }
            SectionCard("Setup checklist") {
                ChecklistRow(
                    Icons.Filled.Layers, "Display over other apps",
                    if (overlayGranted) "Granted" else "Needed for the floating Mini bubble",
                    done = overlayGranted,
                ) {
                    if (!overlayGranted) FilledTonalButton(onClick = {
                        context.startActivity(
                            Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${context.packageName}"))
                        )
                    }) { Text("Grant Overlay") }
                }
                ChecklistRow(
                    Icons.Filled.Notifications, "Notifications",
                    if (notifGranted) "Granted" else "Get pinged when a bot replies",
                    done = notifGranted,
                ) {
                    if (!notifGranted) FilledTonalButton(onClick = {
                        if (Build.VERSION.SDK_INT >= 33 &&
                            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
                        ) notifLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                        else context.startActivity(
                            Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                        )
                    }) { Text("Allow") }
                }

                // Pin Mini — prominent
                Surface(
                    shape = RoundedCornerShape(16.dp),
                    color = if (pinned) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainerHighest,
                    modifier = Modifier.fillMaxWidth().clickable {
                        if (pinned) MiniOverlayService.stop(context)
                        else if (!overlayGranted) context.startActivity(
                            Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${context.packageName}"))
                        ) else MiniOverlayService.start(context)
                    },
                ) {
                    Row(Modifier.padding(14.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Filled.PushPin, null, tint = if (pinned) MiniColors.Teal else MiniColors.Muted)
                        Spacer(Modifier.width(12.dp))
                        Column(Modifier.weight(1f)) {
                            Text("Pin Mini to Screen", fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
                            Text(
                                when {
                                    pinned -> "Mini is floating · drag to the × to dismiss"
                                    !overlayGranted -> "Grant overlay permission first"
                                    config == null -> "Pair first so Mini can listen for replies"
                                    else -> "Floating bubble + reply notifications"
                                },
                                color = MiniColors.Muted, fontSize = 12.sp,
                            )
                        }
                        Switch(checked = pinned, onCheckedChange = { on ->
                            if (!on) MiniOverlayService.stop(context)
                            else if (!overlayGranted) context.startActivity(
                                Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${context.packageName}"))
                            ) else MiniOverlayService.start(context)
                        })
                    }
                }

                Button(
                    onClick = { context.startActivity(Intent(context, MiniChatActivity::class.java)) },
                    enabled = config != null,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(Icons.AutoMirrored.Filled.Chat, null)
                    Spacer(Modifier.width(8.dp))
                    Text("Open Team Chat")
                }
            }

            // Voice
            SectionCard("Voice") {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text("Auto-read new replies", fontWeight = FontWeight.Medium)
                        Text("Mini speaks new bot messages while pinned", color = MiniColors.Muted, fontSize = 12.sp)
                    }
                    Switch(checked = autoRead, onCheckedChange = { autoRead = it; store.autoRead = it })
                }
                Row(verticalAlignment = Alignment.CenterVertically) {
                    OutlinedButton(onClick = {
                        if (speaking) MiniVoicePlayer.stop()
                        else {
                            voiceResult = "Speaking…"
                            MiniVoicePlayer.speak("Hi, I'm Mini. I'll read your team's replies out loud.") { src ->
                                voiceResult = when (src) {
                                    VoiceSource.PC_KOKORO -> "Played with Mini's PC voice (Kokoro)"
                                    VoiceSource.ANDROID_TTS -> "PC voice unavailable — used this phone's voice"
                                    VoiceSource.NONE -> "No voice available. Install a text-to-speech engine."
                                }
                            }
                        }
                    }) {
                        Icon(Icons.AutoMirrored.Filled.VolumeUp, null, Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(if (speaking) "Stop" else "Test Mini voice")
                    }
                }
                voiceResult?.let { Text(it, color = MiniColors.Muted, fontSize = 12.sp) }
            }

            Text(
                "Mini talks to your PC directly on the same Wi-Fi or over Tailscale when away. Nothing goes through the cloud.",
                color = MiniColors.Muted, fontSize = 11.sp,
                modifier = Modifier.padding(horizontal = 4.dp, vertical = 8.dp),
            )
        }
    }
}

@Composable
private fun SectionCard(title: String, content: @Composable () -> Unit) {
    Card(
        shape = RoundedCornerShape(20.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(title, fontWeight = FontWeight.Bold, fontSize = 17.sp)
            content()
        }
    }
}

@Composable
private fun StatusLine(color: Color, text: String) {
    Row(verticalAlignment = Alignment.Top) {
        Box(Modifier.padding(top = 5.dp).size(9.dp).background(color, CircleShape))
        Spacer(Modifier.width(8.dp))
        Text(text, fontSize = 13.sp, color = MaterialTheme.colorScheme.onSurface)
    }
}

@Composable
private fun ChecklistRow(
    icon: ImageVector,
    title: String,
    subtitle: String,
    done: Boolean,
    action: @Composable () -> Unit,
) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Icon(
            if (done) Icons.Filled.CheckCircle else Icons.Filled.RadioButtonUnchecked, null,
            tint = if (done) MiniColors.Good else MiniColors.Muted,
        )
        Spacer(Modifier.width(10.dp))
        Icon(icon, null, tint = MiniColors.Muted, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(8.dp))
        Column(Modifier.weight(1f)) {
            Text(title, fontWeight = FontWeight.Medium)
            Text(subtitle, color = MiniColors.Muted, fontSize = 12.sp)
        }
        action()
    }
}
