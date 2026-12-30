package org.osminiai.mini

import android.app.Activity
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.Locale

/**
 * General files, approvals and agent management for the owner's paired phone.
 * Every approve, deny, start or stop asks for a confirmation dialog first, and the PC
 * independently requires the matching confirmation string.
 */
class OwnerActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        val tab = intent?.getIntExtra(EXTRA_TAB, 0) ?: 0
        setContent { MiniTheme { OwnerScreen(tab) } }
    }

    companion object {
        const val EXTRA_TAB = "org.osminiai.mini.extra.TAB"
        const val TAB_FILES = 0
        const val TAB_APPROVALS = 1
        const val TAB_AGENTS = 2
    }
}

// Ensure IO continuations resume on the Android main looper even under unconfined test dispatchers.
private suspend fun <T> onMain(block: suspend () -> T): T =
    withContext(Dispatchers.Main.immediate) { block() }

private suspend fun <T> owner(config: PairingConfig, store: PairingStore, block: suspend (TeamApi) -> T): T =
    onMain { TeamApi(config).withFallback(config, store) { api, _ -> block(api) } }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun OwnerScreen(initialTab: Int) {
    val context = LocalContext.current
    val store = remember { PairingStore(context) }
    val config = remember { store.load() }
    var tab by remember { mutableIntStateOf(initialTab.coerceIn(0, 2)) }
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Files, approvals & agents") },
                navigationIcon = {
                    IconButton(onClick = { (context as? Activity)?.finish() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back")
                    }
                },
            )
        },
    ) { padding ->
        Column(Modifier.padding(padding).fillMaxSize()) {
            TabRow(selectedTabIndex = tab) {
                listOf("Files", "Approvals", "Agents").forEachIndexed { index, title ->
                    Tab(selected = tab == index, onClick = { tab = index }, text = { Text(title) })
                }
            }
            if (config == null) {
                Text("Not paired yet. Open Settings and scan the QR code from OSminiAI on your PC.", Modifier.padding(16.dp))
            } else when (tab) {
                OwnerActivity.TAB_FILES -> FilesPanel(config, store)
                OwnerActivity.TAB_APPROVALS -> ApprovalsPanel(config, store)
                else -> AgentsPanel(config, store)
            }
        }
    }
}

@Composable
private fun ErrorLine(error: String?) {
    if (error != null) {
        Surface(color = MiniColors.Bad.copy(alpha = 0.2f), modifier = Modifier.fillMaxWidth()) {
            Text(error, Modifier.padding(12.dp), fontSize = 13.sp)
        }
    }
}

@Composable
private fun ConfirmDialog(
    title: String,
    message: String,
    confirmLabel: String,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
    enabled: Boolean = true,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = { Text(message) },
        confirmButton = { TextButton(onClick = onConfirm, enabled = enabled) { Text(confirmLabel) } },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Cancel") } },
    )
}

private fun humanBytes(bytes: Long): String = when {
    bytes < 1024 -> "$bytes B"
    bytes < 1024 * 1024 -> "${bytes / 1024} KB"
    else -> String.format(Locale.US, "%.1f MB", bytes / 1048576.0)
}

private fun dollars(value: Double?): String = if (value == null) "?" else String.format(Locale.US, "$%.2f", value)

// ---- Files ----

@Composable
private fun FilesPanel(config: PairingConfig, store: PairingStore) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var files by remember { mutableStateOf<List<PhoneFile>?>(null) }
    var bots by remember { mutableStateOf(MiniState.latestChat.value?.bots.orEmpty()) }
    var bot by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var staged by remember { mutableStateOf<Picture?>(null) }
    var saving by remember { mutableStateOf<Pair<PhoneFile, ByteArray>?>(null) }

    suspend fun refresh() {
        try {
            files = owner(config, store) { it.fetchPhoneFiles() }
            if (bots.isEmpty()) bots = owner(config, store) { it.fetchChat() }.bots
            error = null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = OwnerParser.message(e)
        }
    }
    LaunchedEffect(Unit) {
        while (true) {
            refresh()
            delay(8_000)
        }
    }

    // ACTION_OPEN_DOCUMENT with every MIME type: PDFs, text, zip, documents, pictures...
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            try {
                val doc = onMain { readDocument(context.contentResolver, uri) }
                val problem = UploadRules.problem(doc.name, doc.bytes.size.toLong())
                if (problem != null) error = problem else staged = doc
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                error = e.message ?: "Couldn't read that file"
            }
        }
    }
    val saver = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("*/*")) { uri ->
        val pending = saving
        saving = null
        if (uri == null || pending == null) return@rememberLauncherForActivityResult
        scope.launch {
            try {
                onMain { writeDocument(context.contentResolver, uri, pending.second) }
                Toast.makeText(context, "Saved ${pending.first.name}", Toast.LENGTH_SHORT).show()
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                error = e.message ?: "Couldn't save the file"
            }
        }
    }

    fun download(file: PhoneFile, then: (ByteArray) -> Unit) {
        busy = true
        scope.launch {
            try {
                val bytes = owner(config, store) { it.downloadFile(file.id) }
                then(bytes)
                error = null
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                error = OwnerParser.message(e)
            } finally {
                busy = false
            }
        }
    }

    val target = bot ?: bots.firstOrNull()
    Column(Modifier.fillMaxSize()) {
        ErrorLine(error)
        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Send a file to a bot", fontWeight = FontWeight.SemiBold)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                bots.forEach { b ->
                    FilterChip(selected = target == b, onClick = { bot = b }, label = { Text(b) })
                }
            }
            Button(
                onClick = { picker.launch(arrayOf("*/*")) },
                enabled = !busy && target != null,
                modifier = Modifier.testTag("choose_file_button"),
            ) {
                Text("Choose a file to upload")
            }
            Text("Any document, PDF, text, zip or picture up to 8 MB. Programs and scripts are refused.", fontSize = 12.sp, color = MiniColors.Muted)
        }
        Text("Files in Team", Modifier.padding(horizontal = 12.dp), fontWeight = FontWeight.SemiBold)
        val list = files
        if (list == null) {
            Text("Loading…", Modifier.padding(12.dp))
        } else if (list.isEmpty()) {
            Text("No files yet.", Modifier.padding(12.dp), color = MiniColors.Muted)
        } else {
            LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                items(list, key = { it.id }) { file ->
                    Card(Modifier.padding(horizontal = 12.dp).fillMaxWidth()) {
                        Column(Modifier.padding(12.dp)) {
                            Text(file.name, maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
                            Text(
                                humanBytes(file.size) + " · " + file.mime + " · " +
                                    (if (file.from == "phone") "sent by you to " else "from ") + file.bot,
                                fontSize = 12.sp, color = MiniColors.Muted,
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                TextButton(enabled = !busy, onClick = {
                                    download(file) { shareBytes(context, file.name, file.mime, it) }
                                }) { Text("Share") }
                                TextButton(
                                    enabled = !busy,
                                    modifier = Modifier.testTag("download_file_${file.name}"),
                                    onClick = {
                                        download(file) {
                                            saving = file to it
                                            saver.launch(UploadRules.safeLocalName(file.name))
                                        }
                                    },
                                ) { Text("Download") }
                            }
                        }
                    }
                }
            }
        }
    }

    staged?.let { doc ->
        ConfirmDialog(
            title = "Send this file?",
            message = "${doc.name} (${humanBytes(doc.bytes.size.toLong())}) will be sent to ${target ?: "a bot"} on your PC.",
            confirmLabel = "Send",
            enabled = target != null && !busy,
            onConfirm = {
                val chosen = target
                staged = null
                if (chosen != null) {
                    busy = true
                    scope.launch {
                        try {
                            owner(config, store) { it.uploadFiles(chosen, "", listOf(doc)) }
                            Toast.makeText(context, "Sent ${doc.name}", Toast.LENGTH_SHORT).show()
                            refresh()
                        } catch (e: Exception) {
                            if (e is CancellationException) throw e
                            error = OwnerParser.message(e)
                        } finally {
                            busy = false
                        }
                    }
                }
            },
            onDismiss = { staged = null },
        )
    }
}

// ---- Approvals ----

@Composable
private fun ApprovalsPanel(config: PairingConfig, store: PairingStore) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var items by remember { mutableStateOf<List<ApprovalItem>?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var confirming by remember { mutableStateOf<Pair<ApprovalItem, Boolean>?>(null) }
    var busy by remember { mutableStateOf(false) }

    suspend fun refresh() {
        try {
            items = owner(config, store) { it.fetchApprovals() }
            error = null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = OwnerParser.message(e)
        }
    }
    LaunchedEffect(Unit) {
        while (true) {
            refresh()
            delay(4_000)
        }
    }

    Column(Modifier.fillMaxSize()) {
        ErrorLine(error)
        val list = items
        if (list == null) {
            Text("Loading…", Modifier.padding(12.dp))
        } else if (list.isEmpty()) {
            Text("Nothing is waiting for your approval.", Modifier.padding(12.dp), color = MiniColors.Muted)
        } else {
            LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                items(list, key = { it.id }) { item ->
                    Card(Modifier.padding(horizontal = 12.dp, vertical = 4.dp).fillMaxWidth()) {
                        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text(item.summary, fontWeight = FontWeight.SemiBold)
                            Text(
                                item.kind + (item.session?.let { " · session $it" } ?: ""),
                                fontSize = 12.sp, color = MiniColors.Muted,
                            )
                            item.detail?.let { Text(it, fontSize = 12.sp, maxLines = 4, overflow = TextOverflow.Ellipsis) }
                            if (item.paid) {
                                Surface(
                                    color = MiniColors.Warn.copy(alpha = 0.18f),
                                    shape = RoundedCornerShape(8.dp),
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Column(Modifier.padding(10.dp)) {
                                        Text("PAID · about ${dollars(item.estimatedCostUsd)}", fontWeight = FontWeight.Bold)
                                        Text("Monthly spending limit: ${dollars(item.monthlyLimitUsd)}. The PC checks this limit again before anything starts.", fontSize = 12.sp)
                                        item.warning?.let { Text(it, fontSize = 12.sp) }
                                        if (item.overLimit) {
                                            Text("This job would pass your monthly limit, so the PC will refuse it.", fontSize = 12.sp, color = MiniColors.Bad)
                                        }
                                    }
                                }
                            }
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                OutlinedButton(enabled = !busy, onClick = { confirming = item to false }) { Text("Deny") }
                                Button(enabled = !busy && !(item.paid && item.overLimit), onClick = { confirming = item to true }) {
                                    Text("Approve")
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    confirming?.let { (item, approve) ->
        val paidNote = if (approve && item.paid) {
            "\n\nThis spends real money: about ${dollars(item.estimatedCostUsd)} (monthly limit ${dollars(item.monthlyLimitUsd)}). The PC checks the limit again before it starts."
        } else ""
        ConfirmDialog(
            title = if (approve) "Approve this?" else "Deny this?",
            message = item.summary + paidNote,
            confirmLabel = if (approve) "Yes, approve" else "Yes, deny",
            onConfirm = {
                confirming = null
                busy = true
                scope.launch {
                    try {
                        owner(config, store) { it.decideApproval(item.id, approve) }
                        Toast.makeText(context, if (approve) "Approved" else "Denied", Toast.LENGTH_SHORT).show()
                        refresh()
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        error = OwnerParser.message(e)
                        refresh()
                    } finally {
                        busy = false
                    }
                }
            },
            onDismiss = { confirming = null },
        )
    }
}

// ---- Agents ----

@Composable
private fun AgentsPanel(config: PairingConfig, store: PairingStore) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var overview by remember { mutableStateOf<AgentsOverview?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var starting by remember { mutableStateOf<AgentLauncher?>(null) }
    var task by remember { mutableStateOf("") }
    var stopping by remember { mutableStateOf<AgentRun?>(null) }
    var busy by remember { mutableStateOf(false) }

    suspend fun refresh() {
        try {
            overview = owner(config, store) { it.fetchAgents() }
            error = null
        } catch (e: Exception) {
            if (e is CancellationException) throw e
            error = OwnerParser.message(e)
        }
    }
    LaunchedEffect(Unit) {
        while (true) {
            refresh()
            delay(5_000)
        }
    }

    Column(Modifier.fillMaxSize()) {
        ErrorLine(error)
        val data = overview
        if (data == null) {
            Text("Loading…", Modifier.padding(12.dp))
        } else {
            LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                item { Text("Agents on your PC", Modifier.padding(12.dp, 8.dp), fontWeight = FontWeight.SemiBold) }
                if (data.launchers.isEmpty()) {
                    item { Text("No coding agents found on the PC.", Modifier.padding(horizontal = 12.dp), color = MiniColors.Muted) }
                }
                items(data.launchers, key = { "l:" + it.name }) { agent ->
                    Card(Modifier.padding(horizontal = 12.dp).fillMaxWidth()) {
                        Row(Modifier.padding(12.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(agent.name, fontWeight = FontWeight.Medium)
                                if (agent.note.isNotBlank()) Text(agent.note, fontSize = 12.sp, color = MiniColors.Muted)
                            }
                            Spacer(Modifier.width(8.dp))
                            Button(
                                modifier = Modifier.testTag("start_agent_${agent.name}"),
                                enabled = agent.launchable && !busy,
                                onClick = { task = ""; starting = agent },
                            ) { Text("Start") }
                        }
                    }
                }
                item { Text("Runs", Modifier.padding(12.dp, 8.dp), fontWeight = FontWeight.SemiBold) }
                if (data.runs.isEmpty()) {
                    item { Text("No runs yet.", Modifier.padding(horizontal = 12.dp), color = MiniColors.Muted) }
                }
                items(data.runs.reversed(), key = { "r:" + it.id }) { run ->
                    Card(Modifier.padding(horizontal = 12.dp).fillMaxWidth()) {
                        Row(Modifier.padding(12.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                            Column(Modifier.weight(1f)) {
                                Text(run.agent + " · " + run.status, fontWeight = FontWeight.Medium)
                                Text(run.task, fontSize = 12.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, color = MiniColors.Muted)
                            }
                            Spacer(Modifier.width(8.dp))
                            if (run.running) {
                                OutlinedButton(
                                    modifier = Modifier.testTag("stop_run_${run.agent}"),
                                    enabled = !busy,
                                    onClick = { stopping = run },
                                ) { Text("Stop") }
                            }
                        }
                    }
                }
                if (data.reporters.isNotEmpty()) {
                    item {
                        Text(
                            "Recently active: " + data.reporters.joinToString(", "),
                            Modifier.padding(12.dp), fontSize = 12.sp, color = MiniColors.Muted,
                        )
                    }
                }
            }
        }
    }

    starting?.let { agent ->
        AlertDialog(
            onDismissRequest = { starting = null },
            title = { Text("Start ${agent.name}?") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("${agent.name} will run on your PC with this task. It can change files there.")
                    OutlinedTextField(value = task, onValueChange = { task = it.take(4000) }, label = { Text("Task") })
                }
            },
            confirmButton = {
                TextButton(enabled = task.isNotBlank() && !busy, onClick = {
                    val chosen = agent
                    val text = task
                    starting = null
                    busy = true
                    scope.launch {
                        try {
                            owner(config, store) { it.startAgent(chosen.name, text) }
                            Toast.makeText(context, "Started ${chosen.name}", Toast.LENGTH_SHORT).show()
                            refresh()
                        } catch (e: Exception) {
                            if (e is CancellationException) throw e
                            error = OwnerParser.message(e)
                        } finally {
                            busy = false
                        }
                    }
                }) { Text("Start on PC") }
            },
            dismissButton = { TextButton(onClick = { starting = null }) { Text("Cancel") } },
        )
    }

    stopping?.let { run ->
        ConfirmDialog(
            title = "Stop ${run.agent}?",
            message = "This ends the run on your PC. Unsaved work in it is lost.",
            confirmLabel = "Yes, stop",
            onConfirm = {
                stopping = null
                busy = true
                scope.launch {
                    try {
                        owner(config, store) { it.stopAgent(run.id) }
                        Toast.makeText(context, "Stopped", Toast.LENGTH_SHORT).show()
                        refresh()
                    } catch (e: Exception) {
                        if (e is CancellationException) throw e
                        error = OwnerParser.message(e)
                    } finally {
                        busy = false
                    }
                }
            },
            onDismiss = { stopping = null },
        )
    }
}
