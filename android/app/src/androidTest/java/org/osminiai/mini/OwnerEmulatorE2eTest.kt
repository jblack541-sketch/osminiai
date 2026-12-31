package org.osminiai.mini

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTextInput
import androidx.core.content.FileProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.espresso.Espresso
import androidx.test.espresso.intent.Intents
import androidx.test.espresso.intent.matcher.IntentMatchers
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.FixMethodOrder
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.junit.runners.MethodSorters
import java.io.File
import java.net.URLEncoder
import java.security.MessageDigest
import java.util.Base64
import java.util.concurrent.TimeUnit
import java.util.UUID
import kotlinx.coroutines.runBlocking

/**
 * Real Android emulator end-to-end test exercising MainActivity pairing and OwnerActivity
 * (Files, Approvals, Agents), Team chat and new-message diff detection against a real
 * osminiai server running on the CI runner at 10.0.2.2. Emulator evidence only.
 *
 * Instrumentation arguments (passed by scripts/android-emulator-e2e.py):
 *  - phone_url:   http://10.0.2.2:<phone_port>
 *  - phone_token: scoped phone token from /api/team/phone-invite
 *  - invite_code: osmphone1.<base64url> invite carrying phone_url and phone_token
 *  - helper_url:  http://10.0.2.2:<helper_port> host orchestrator for screencap & server verification
 */
@RunWith(AndroidJUnit4::class)
@FixMethodOrder(MethodSorters.NAME_ASCENDING)
class OwnerEmulatorE2eTest {
    @get:Rule
    val composeRule = createEmptyComposeRule()

    private val args get() = InstrumentationRegistry.getArguments()
    private val phoneUrl get() = args.getString("phone_url").orEmpty()
    private val phoneToken get() = args.getString("phone_token").orEmpty()
    private val inviteCode get() = args.getString("invite_code").orEmpty()
    private val helperUrl get() = args.getString("helper_url").orEmpty()
    private val targetContext get() = InstrumentationRegistry.getInstrumentation().targetContext

    private val http = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .build()
    private val jsonMedia = "application/json; charset=utf-8".toMediaType()

    @Before
    fun requireRunnerConfig() {
        assumeTrue(
            "Emulator E2E instrumentation args not provided",
            phoneUrl.isNotBlank() && phoneToken.isNotBlank() && inviteCode.isNotBlank() && helperUrl.isNotBlank(),
        )
    }

    private fun encode(s: String): String = URLEncoder.encode(s, "UTF-8").replace("+", "%20")

    private fun sha256Hex(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun helperGet(path: String): JSONObject {
        val req = Request.Builder().url(helperUrl.trimEnd('/') + path).get().build()
        http.newCall(req).execute().use { res ->
            val body = res.body?.string().orEmpty()
            assertEquals("helper GET $path failed: $body", 200, res.code)
            return JSONObject(body)
        }
    }

    private fun helperPost(path: String, body: String = "{}"): JSONObject {
        val req = Request.Builder()
            .url(helperUrl.trimEnd('/') + path)
            .post(body.toRequestBody(jsonMedia))
            .build()
        http.newCall(req).execute().use { res ->
            val text = res.body?.string().orEmpty()
            assertEquals("helper POST $path failed: $text", 200, res.code)
            return JSONObject(text)
        }
    }

    private fun ensurePaired() {
        val store = PairingStore(targetContext)
        val current = store.load()
        if (current == null || current.host != phoneUrl || current.token != phoneToken) {
            store.save(PairingConfig(phoneUrl, phoneToken, worked = true))
        }
    }

    @Test
    fun test01_pairAndConnectToRealServer() {
        assertTrue("runner must supply a phone invite", inviteCode.startsWith("osmphone1."))
        val store = PairingStore(targetContext)
        store.clear()
        ActivityScenario.launch(MainActivity::class.java).use {
            composeRule.waitUntil(20_000) {
                composeRule.onAllNodesWithText("Paste Invite Code").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Paste Invite Code")
                .performScrollTo()
                .performClick()
                .performTextInput(inviteCode)
            Espresso.closeSoftKeyboard()
            composeRule.onNodeWithText("Pair")
                .performScrollTo()
                .performClick()
            composeRule.waitUntil(30_000) {
                composeRule.onAllNodesWithText("Connected to ", substring = true)
                    .fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Connected to ", substring = true).performScrollTo()
            composeRule.waitForIdle()
            val saved = store.load()
            assertNotNull("PairingStore should hold saved config after pairing", saved)
            assertEquals(phoneUrl, saved!!.host)
            assertEquals(phoneToken, saved.token)
            val snap = helperGet("/screencap?name=emulator-pairing.png")
            assertTrue("pairing screenshot must succeed", snap.optBoolean("ok", false))
        }
    }

    @Test
    fun test02_ownerFilesTabUploadsAndListsGeneralFile() {
        ensurePaired()
        val pdfBytes = "%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n".toByteArray()
        val sharedDir = File(targetContext.cacheDir, "shared").apply { mkdirs() }
        val pdfFile = File(sharedDir, "emulator-report.pdf")
        pdfFile.writeBytes(pdfBytes)
        val uri = FileProvider.getUriForFile(targetContext, "${targetContext.packageName}.files", pdfFile)

        val intent = Intent(targetContext, OwnerActivity::class.java)
            .putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_FILES)

        Intents.init()
        try {
            val resultIntent = Intent()
                .setData(uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            Intents.intending(IntentMatchers.hasAction(Intent.ACTION_OPEN_DOCUMENT))
                .respondWith(Instrumentation.ActivityResult(Activity.RESULT_OK, resultIntent))

            ActivityScenario.launch<OwnerActivity>(intent).use {
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithText("e2e-bot").fetchSemanticsNodes().isNotEmpty() &&
                        composeRule.onAllNodesWithTag("choose_file_button").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithTag("choose_file_button")
                    .assertIsEnabled()
                    .performClick()

                composeRule.waitUntil(15_000) {
                    composeRule.onAllNodesWithText("Send this file?").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithText("emulator-report.pdf", substring = true).assertIsDisplayed()
                composeRule.onNodeWithText("Send").performClick()

                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithText("Send this file?").fetchSemanticsNodes().isEmpty() &&
                        composeRule.onAllNodesWithText("emulator-report.pdf").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.waitForIdle()
                val snap = helperGet("/screencap?name=files-tab.png")
                assertTrue("files screenshot must succeed", snap.optBoolean("ok", false))

                val verified = helperGet("/verify-file?name=${encode("emulator-report.pdf")}")
                assertTrue("server must have stored emulator-report.pdf", verified.optBoolean("ok", false))
            }
        } finally {
            Intents.release()
        }
    }

    @Test
    fun test03_ownerApprovalsTabApprovesPendingRequest() {
        ensurePaired()
        val trigger = helperPost("/trigger-approval")
        assertTrue("trigger-approval must succeed", trigger.optBoolean("ok", false))
        val approvalId = trigger.getString("id")
        val marker = trigger.getString("marker")

        val intent = Intent(targetContext, OwnerActivity::class.java)
            .putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_APPROVALS)

        ActivityScenario.launch<OwnerActivity>(intent).use {
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText(marker, substring = true).fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("Approve").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Approve").performClick()

            composeRule.waitUntil(15_000) {
                composeRule.onAllNodesWithText("Approve this?").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("Yes, approve").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.waitForIdle()
            val snap = helperGet("/screencap?name=approvals-tab.png")
            assertTrue("approvals screenshot must succeed", snap.optBoolean("ok", false))

            composeRule.onNodeWithText("Yes, approve").performClick()

            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("Approve this?").fetchSemanticsNodes().isEmpty() &&
                    composeRule.onAllNodesWithText("Nothing is waiting for your approval.")
                        .fetchSemanticsNodes().isNotEmpty()
            }
            val verified = helperGet("/verify-approval?id=${encode(approvalId)}")
            assertTrue("server must record approval as allowed", verified.optBoolean("ok", false))
            assertEquals("allowed", verified.optString("state"))
        }
    }

    @Test
    fun test04_ownerAgentsTabStartsAndStopsAgentWithConfirmation() {
        ensurePaired()
        val intent = Intent(targetContext, OwnerActivity::class.java)
            .putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_AGENTS)

        ActivityScenario.launch<OwnerActivity>(intent).use {
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("DemoAgent").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithTag("start_agent_DemoAgent").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithTag("start_agent_DemoAgent").assertIsEnabled().performClick()

            composeRule.waitUntil(15_000) {
                composeRule.onAllNodesWithText("Start DemoAgent?").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Task").performClick().performTextInput("emulator e2e task")
            Espresso.closeSoftKeyboard()
            composeRule.onNodeWithText("Start on PC").performClick()

            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("DemoAgent · running").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithTag("stop_run_DemoAgent").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.waitForIdle()
            val snap = helperGet("/screencap?name=agents-tab.png")
            assertTrue("agents screenshot must succeed", snap.optBoolean("ok", false))

            composeRule.onNodeWithTag("stop_run_DemoAgent").performClick()
            composeRule.waitUntil(15_000) {
                composeRule.onAllNodesWithText("Stop DemoAgent?").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("Yes, stop").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Yes, stop").performClick()

            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("Stop DemoAgent?").fetchSemanticsNodes().isEmpty() &&
                    composeRule.onAllNodesWithText("DemoAgent · stopped").fetchSemanticsNodes().isNotEmpty()
            }
            val verified = helperGet("/verify-agent-stopped?agent=${encode("DemoAgent")}")
            assertTrue("server must record DemoAgent run as stopped", verified.optBoolean("ok", false))
        }
    }

    private fun fetchChat(): TeamChat = runBlocking {
        TeamApi(PairingConfig(phoneUrl, phoneToken, worked = true)).fetchChat()
    }

    @Test
    fun test05_teamChatSendsAndReceives() {
        ensurePaired()
        val outgoing = "emulator-send-${UUID.randomUUID()}"
        val intent = Intent(targetContext, MiniChatActivity::class.java)
            .putExtra(MiniChatActivity.EXTRA_BOT, "e2e-bot")
        ActivityScenario.launch<MiniChatActivity>(intent).use {
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("Message e2e-bot…").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Message e2e-bot…").performTextInput(outgoing)
            Espresso.closeSoftKeyboard()
            composeRule.onNodeWithContentDescription("Send").assertIsEnabled().performClick()
            val verified = helperGet("/verify-team-message?text=${encode(outgoing)}")
            assertTrue("UI message must reach server", verified.getBoolean("ok"))
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText(outgoing).fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("Message e2e-bot…").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText(outgoing).assertIsDisplayed()
            val incoming = helperPost("/trigger-team-post").getString("text")
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText(incoming).fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText(incoming).assertIsDisplayed()
            composeRule.waitForIdle()
            assertTrue(helperGet("/screencap?name=team-chat.png").getBoolean("ok"))
        }
    }

    @Test
    fun test06_newTeamMessageDiffDetection() {
        ensurePaired()
        val tracker = MessageDiffTracker()
        val baseline = fetchChat().posts
        assertTrue("first poll must suppress historical notifications", tracker.update(baseline).isEmpty())
        assertTrue("unchanged poll must not notify", tracker.update(baseline).isEmpty())
        val incoming = helperPost("/trigger-team-post").getString("text")
        val updated = fetchChat().posts
        val expected = updated.single { it.bot == "e2e-bot" && it.text == incoming }
        val fresh = tracker.update(updated)
        assertEquals("new live Team post must be detected exactly once", listOf(expected), fresh)
        assertTrue("repeat poll must not duplicate notifications", tracker.update(updated).isEmpty())
    }

    @Test
    fun test07_downloadFileFromComputer() {
        ensurePaired()
        val seeded = helperPost("/seed-computer-file")
        assertTrue("seed-computer-file must succeed", seeded.optBoolean("ok", false))
        val fileId = seeded.getString("id")
        val fileName = seeded.getString("name")
        val expectedSize = seeded.getLong("bytes")
        val expectedSha256 = seeded.getString("sha256")
        val expectedMarker = seeded.getString("marker")

        val sharedDir = File(targetContext.cacheDir, "shared").apply { mkdirs() }
        val destFile = File(sharedDir, "downloaded-$fileName")
        if (destFile.exists()) destFile.delete()
        destFile.writeBytes(ByteArray(0))
        val destUri = FileProvider.getUriForFile(targetContext, "${targetContext.packageName}.files", destFile)

        val intent = Intent(targetContext, OwnerActivity::class.java)
            .putExtra(OwnerActivity.EXTRA_TAB, OwnerActivity.TAB_FILES)

        Intents.init()
        try {
            val resultIntent = Intent()
                .setData(destUri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            Intents.intending(IntentMatchers.hasAction(Intent.ACTION_CREATE_DOCUMENT))
                .respondWith(Instrumentation.ActivityResult(Activity.RESULT_OK, resultIntent))

            ActivityScenario.launch<OwnerActivity>(intent).use {
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithText(fileName).fetchSemanticsNodes().isNotEmpty() &&
                        composeRule.onAllNodesWithTag("download_file_$fileName").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithText(fileName).assertIsDisplayed()
                composeRule.onNodeWithTag("download_file_$fileName")
                    .assertIsEnabled()
                    .performClick()

                composeRule.waitUntil(25_000) {
                    destFile.exists() &&
                        destFile.length() == expectedSize &&
                        runCatching { sha256Hex(destFile.readBytes()) == expectedSha256 }.getOrDefault(false)
                }
                composeRule.waitForIdle()

                Intents.intended(IntentMatchers.hasAction(Intent.ACTION_CREATE_DOCUMENT))
                Intents.intended(IntentMatchers.hasExtra(Intent.EXTRA_TITLE, fileName))

                val downloadedBytes = destFile.readBytes()
                assertEquals("downloaded byte count must match server file", expectedSize, downloadedBytes.size.toLong())
                assertEquals("downloaded sha256 must match server file", expectedSha256, sha256Hex(downloadedBytes))
                val downloadedText = downloadedBytes.toString(Charsets.UTF_8)
                assertTrue("downloaded content must contain seeded marker", downloadedText.contains(expectedMarker))

                val payload = JSONObject()
                    .put("id", fileId)
                    .put("name", fileName)
                    .put("data_b64", Base64.getEncoder().encodeToString(downloadedBytes))
                    .toString()
                val verified = helperPost("/verify-file-download", payload)
                assertTrue("host must verify downloaded file bytes against server", verified.optBoolean("ok", false))

                val snap = helperGet("/screencap?name=files-download.png")
                assertTrue("files download screenshot must succeed", snap.optBoolean("ok", false))
            }
        } finally {
            Intents.release()
        }
    }

    @Test
    fun test08_redesignedUnifiedHomeBuiltinChatPhotoImageAndWatch() {
        ensurePaired()
        // 1. Unified Agent List Home & Watch Tab
        ActivityScenario.launch(MainActivity::class.java).use {
            composeRule.waitUntil(25_000) {
                composeRule.onAllNodesWithText("Helper Bot").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("e2e-bot").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.onNodeWithText("Helper Bot").assertIsDisplayed()
            composeRule.onNodeWithText("e2e-bot").assertIsDisplayed()
            composeRule.waitForIdle()
            assertTrue(helperGet("/screencap?name=home-agents.png").getBoolean("ok"))

            // Switch to Watch tab
            composeRule.onNodeWithTag("nav_watch").performClick()
            composeRule.waitUntil(15_000) {
                composeRule.onAllNodesWithText("What agents are doing").fetchSemanticsNodes().isNotEmpty() &&
                    composeRule.onAllNodesWithText("Helper Bot").fetchSemanticsNodes().isNotEmpty()
            }
            composeRule.waitForIdle()
            assertTrue(helperGet("/screencap?name=watch-tab.png").getBoolean("ok"))
        }

        // 2. Open built-in Helper Bot chat, send text, receive mocked LLM reply, send photo, see image card & inline approval
        val unified = runBlocking {
            TeamApi(PairingConfig(phoneUrl, phoneToken, worked = true)).fetchUnifiedAgents()
        }
        val helperAgent = unified.agents.first { it.name == "Helper Bot" && it.isBuiltin }

        // Prepare a landscape test image for the photo picker
        val fixture = android.graphics.Bitmap.createBitmap(480, 240, android.graphics.Bitmap.Config.ARGB_8888)
        fixture.eraseColor(android.graphics.Color.rgb(34, 92, 117))
        val canvas = android.graphics.Canvas(fixture)
        val paint = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
        paint.color = android.graphics.Color.rgb(255, 211, 105)
        canvas.drawCircle(365f, 65f, 35f, paint)
        paint.color = android.graphics.Color.rgb(45, 150, 120)
        canvas.drawRect(0f, 160f, 480f, 240f, paint)
        paint.color = android.graphics.Color.WHITE
        paint.textSize = 38f
        canvas.drawText("Phone photo", 30f, 125f, paint)
        val photoBytes = java.io.ByteArrayOutputStream()
        fixture.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, photoBytes)
        fixture.recycle()
        val pngBytes = photoBytes.toByteArray()
        val sharedDir = File(targetContext.cacheDir, "shared").apply { mkdirs() }
        val photoFile = File(sharedDir, "phone-shot.png")
        photoFile.writeBytes(pngBytes)
        val photoUri = FileProvider.getUriForFile(targetContext, "${targetContext.packageName}.files", photoFile)

        val chatIntent = Intent(targetContext, MiniChatActivity::class.java)
            .putExtra(MiniChatActivity.EXTRA_AGENT_ID, helperAgent.id)
            .putExtra(MiniChatActivity.EXTRA_AGENT_KIND, UnifiedAgent.KIND_BUILTIN)
            .putExtra(MiniChatActivity.EXTRA_AGENT_NAME, helperAgent.name)

        Intents.init()
        try {
            val pickResult = Intent()
                .setData(photoUri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            Intents.intending(IntentMatchers.hasAction(Intent.ACTION_OPEN_DOCUMENT))
                .respondWith(Instrumentation.ActivityResult(Activity.RESULT_OK, pickResult))

            ActivityScenario.launch<MiniChatActivity>(chatIntent).use {
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithTag("chat_input").fetchSemanticsNodes().isNotEmpty()
                }
                // Send text message to built-in agent and verify mocked LLM reply
                composeRule.onNodeWithTag("chat_input").performTextInput("Hello from Mini phone")
                Espresso.closeSoftKeyboard()
                composeRule.onNodeWithTag("chat_send_button").assertIsEnabled().performClick()
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithText("Mock reply from Helper Bot", substring = true)
                        .fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.waitForIdle()
                assertTrue(helperGet("/screencap?name=builtin-chat-reply.png").getBoolean("ok"))

                // Attach a photo via + menu -> Photo and send
                composeRule.onNodeWithTag("composer_plus_button").performClick()
                composeRule.waitUntil(10_000) {
                    composeRule.onAllNodesWithTag("plus_menu_photo").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithTag("plus_menu_photo").performClick()
                composeRule.waitUntil(15_000) {
                    composeRule.onAllNodesWithText("phone-shot.png").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithTag("chat_input").performTextInput("Check this photo")
                Espresso.closeSoftKeyboard()
                composeRule.onNodeWithTag("chat_send_button").assertIsEnabled().performClick()
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithText("Mock reply from Helper Bot: got 'Check this photo", substring = true)
                        .fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.waitForIdle()
                assertTrue(helperGet("/screencap?name=builtin-chat-photo.png").getBoolean("ok"))

                // Seed a generated image card & a pending approval, then approve inline
                assertTrue(helperPost("/seed-builtin-media").getBoolean("ok"))
                val trigger = helperPost("/trigger-approval")
                assertTrue(trigger.getBoolean("ok"))
                val approvalId = trigger.getString("id")

                // Ask the chat to reload now, the same way the header Refresh button does,
                // so the seeded image and the new approval are not waiting on the next poll.
                composeRule.onNodeWithContentDescription("Refresh").performClick()
                try {
                    composeRule.waitUntil(25_000) {
                        composeRule.onAllNodesWithText("generated-art.png").fetchSemanticsNodes().isNotEmpty() &&
                            composeRule.onAllNodesWithTag("inline_allow_button").fetchSemanticsNodes().isNotEmpty()
                    }
                } catch (t: Throwable) {
                    helperGet("/screencap?name=builtin-chat-missing-image-approval.png")
                    throw t
                }
                composeRule.waitUntil(15_000) {
                    composeRule.onAllNodesWithContentDescription("generated-art.png").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.waitForIdle()
                composeRule.onNodeWithText("generated-art.png").assertIsDisplayed()
                composeRule.onNodeWithContentDescription("generated-art.png").assertIsDisplayed()
                composeRule.onNodeWithTag("inline_allow_button").assertIsDisplayed()
                composeRule.onNodeWithTag("inline_deny_button").assertIsDisplayed()
                assertTrue(helperGet("/screencap?name=builtin-chat-image-approval.png").getBoolean("ok"))

                // Tap inline Allow and confirm
                composeRule.onNodeWithTag("inline_allow_button").performClick()
                composeRule.waitUntil(10_000) {
                    composeRule.onAllNodesWithText("Yes, approve").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithText("Yes, approve").performClick()
                val verified = helperGet("/verify-approval?id=${encode(approvalId)}")
                assertTrue("inline approval must succeed on server", verified.optBoolean("ok", false))

                // Deny a second inline approval and confirm the PC records the denial.
                val triggerDeny = helperPost("/trigger-approval")
                assertTrue(triggerDeny.getBoolean("ok"))
                val denyId = triggerDeny.getString("id")
                composeRule.waitUntil(25_000) {
                    composeRule.onAllNodesWithTag("inline_deny_button").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.onNodeWithTag("inline_deny_button").assertIsDisplayed().performClick()
                composeRule.waitUntil(10_000) {
                    composeRule.onAllNodesWithText("Yes, deny").fetchSemanticsNodes().isNotEmpty()
                }
                composeRule.waitForIdle()
                assertTrue(helperGet("/screencap?name=builtin-chat-deny.png").getBoolean("ok"))
                composeRule.onNodeWithText("Yes, deny").performClick()
                val denied = helperGet("/verify-approval-denied?id=${encode(denyId)}")
                assertTrue("inline deny must be recorded on server", denied.optBoolean("ok", false))
            }
        } finally {
            Intents.release()
        }
    }
}
