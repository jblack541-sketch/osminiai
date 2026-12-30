package org.osminiai.mini

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import java.util.concurrent.TimeUnit
import java.util.concurrent.FutureTask

/**
 * JVM integration test of the phone's real [TeamApi] owner calls against a real local
 * osminiai server. It runs only when CI exports:
 *  OSMINIAI_E2E_PHONE_URL   the paired-phone listener, e.g. http://127.0.0.1:7429
 *  OSMINIAI_E2E_PHONE_TOKEN the phone token from /api/team/phone-invite
 *  OSMINIAI_E2E_LOCAL_URL   the local dashboard, e.g. http://127.0.0.1:17440
 * Without them every test is skipped (JUnit assumptions), so plain unit-test runs stay offline.
 */
class LiveServerIntegrationTest {
    private val phoneUrl = System.getenv("OSMINIAI_E2E_PHONE_URL").orEmpty()
    private val phoneToken = System.getenv("OSMINIAI_E2E_PHONE_TOKEN").orEmpty()
    private val localUrl = System.getenv("OSMINIAI_E2E_LOCAL_URL").orEmpty()
    private val http = OkHttpClient.Builder()
        .readTimeout(90, TimeUnit.SECONDS)
        .build()
    private val json = "application/json".toMediaType()

    @Before fun requireServer() {
        assumeTrue("no live server configured", phoneUrl.isNotBlank() && phoneToken.isNotBlank() && localUrl.isNotBlank())
    }

    private fun api() = TeamApi(PairingConfig(phoneUrl, phoneToken), phoneUrl)

    private fun call(
        method: String,
        url: String,
        token: String?,
        body: String? = null,
        agent: Boolean = false,
        agentUa: Boolean = false,
    ): Pair<Int, String> {
        val builder = Request.Builder().url(url)
        if (token != null) builder.header("Authorization", "Bearer $token")
        if (agent) builder.header("x-osminiai-agent", "1")
        if (agentUa) builder.header("User-Agent", "OSminiAI-Agent/2.0")
        builder.method(method, if (method == "GET") null else (body ?: "{}").toRequestBody(json))
        http.newCall(builder.build()).execute().use { return it.code to it.body?.string().orEmpty() }
    }

    private suspend fun expectApi(code: Int, block: suspend () -> Unit) {
        try {
            block()
            fail("expected HTTP $code")
        } catch (e: ApiException) {
            assertEquals(code, e.code)
        }
    }

    @Test fun generalFilesUploadListDownloadAndRefusals() = runBlocking {
        val pdf = "%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n".toByteArray()
        val zip = byteArrayOf(0x50, 0x4B, 3, 4, 1, 2, 3, 4)
        api().uploadFiles("e2e-bot", "", listOf(Picture("e2e report.pdf", pdf)))
        api().uploadFiles("e2e-bot", "here is a zip", listOf(Picture("bundle.zip", zip)))
        val files = api().fetchPhoneFiles()
        val report = files.first { it.name == "e2e report.pdf" }
        assertEquals("application/pdf", report.mime)
        assertEquals("phone", report.from)
        assertFalse(report.image)
        assertArrayEquals(pdf, api().downloadFile(report.id))
        assertArrayEquals(zip, api().downloadFile(files.first { it.name == "bundle.zip" }.id))
        // Programs, scripts, path traversal, and files whose content does not match their name are refused by the PC.
        expectApi(400) { api().uploadFiles("e2e-bot", "", listOf(Picture("../escape.pdf", pdf))) }
        expectApi(415) { api().uploadFiles("e2e-bot", "", listOf(Picture("setup.exe", byteArrayOf(77, 90)))) }
        expectApi(415) { api().uploadFiles("e2e-bot", "", listOf(Picture("notes.txt", "#!/bin/sh\necho hi".toByteArray()))) }
        expectApi(415) { api().uploadFiles("e2e-bot", "", listOf(Picture("fake.pdf", "not a pdf".toByteArray()))) }
        // Too large: refused by the PC even if the phone-side check were bypassed.
        val big = Picture("big.bin", ByteArray(8 * 1024 * 1024 + 1))
        val body = JSONObject().put("bot", "e2e-bot").put("text", "x").put(
            "files",
            org.json.JSONArray().put(
                JSONObject().put("name", big.name).put("data", java.util.Base64.getEncoder().encodeToString(big.bytes)),
            ),
        )
        assertEquals(413, call("POST", "$phoneUrl/api/phone/files", phoneToken, body.toString()).first)
    }

    @Test fun ownerEndpointsRefuseAgentsAndUnpairedCallers() {
        val botToken = JSONObject(call("POST", "$localUrl/api/team", null, """{"action":"rotate"}""").second).getString("token")
        val paths = listOf(
            "GET" to "/api/phone/files",
            "GET" to "/api/phone/approvals",
            "GET" to "/api/phone/agents",
            "POST" to "/api/phone/approvals/x/decide",
            "POST" to "/api/phone/agents/start",
            "POST" to "/api/phone/agents/x/stop",
        )
        for ((method, path) in paths) {
            val url = phoneUrl + path
            assertEquals("$path no token", 403, call(method, url, null).first)
            assertEquals("$path wrong token", 403, call(method, url, "not-a-token").first)
            assertEquals("$path bot (agent) token", 403, call(method, url, botToken).first)
            assertEquals("$path agent marker", 403, call(method, url, phoneToken, agent = true).first)
            assertEquals("$path agent UA", 403, call(method, url, phoneToken, agentUa = true).first)
        }
        // The same phone token still works for the owner.
        assertEquals(200, call("GET", "$phoneUrl/api/phone/approvals", phoneToken).first)
    }

    @Test fun approvalsNeedExplicitConfirmationThenDecide() = runBlocking {
        assertEquals(200, call("POST", "$localUrl/api/approvals", null, """{"enabled":true,"timeout_ms":60000}""").first)
        try {
            for (approve in listOf(false, true)) {
                val outcome = FutureTask {
                    // Writing outside the workspace blocks until the owner decides.
                    call("POST", "$localUrl/v1/vfs/file", null,
                        """{"path":"../e2e-outside-${approve}.txt","content":"x"}""").first
                }
                val writer = Thread(outcome, "approval-vfs-writer")
                writer.start()
                var waiting: ApprovalItem? = null
                for (attempt in 0 until 200) {
                    waiting = api().fetchApprovals().firstOrNull { it.summary.contains("e2e-outside-$approve") }
                    if (waiting != null) break
                    if (outcome.isDone) error("write ended before approval: HTTP ${outcome.get()}")
                    delay(100)
                }
                val item = waiting ?: error("approval did not show up")
                assertFalse(item.paid)
                assertEquals("gate", item.source)
                // No or wrong confirmation: nothing is decided.
                expectApi(428) { api().decideApproval(item.id, approve, confirm = "") }
                expectApi(428) { api().decideApproval(item.id, approve, confirm = "approve:other") }
                expectApi(428) { api().decideApproval(item.id, approve, confirm = Confirmations.approval(!approve, item.id)) }
                assertTrue(api().fetchApprovals().any { it.id == item.id })
                // The agent marker is refused even with the right phone token and confirmation.
                val agentCall = call("POST", "$phoneUrl/api/phone/approvals/${item.id}/decide", phoneToken,
                    """{"decision":"${if (approve) "approve" else "deny"}","confirm":"${Confirmations.approval(approve, item.id)}"}""",
                    agent = true)
                assertEquals(403, agentCall.first)
                assertTrue(api().fetchApprovals().any { it.id == item.id })
                // Explicit confirmation from the paired phone decides it.
                val state = JSONObject(api().decideApproval(item.id, approve)).getString("state")
                assertEquals(if (approve) "allowed" else "denied", state)
                val status = outcome.get(5, TimeUnit.SECONDS)
                // Allowing the gate must still preserve VFS traversal validation.
                assertTrue("outside write must be refused (approve=$approve): HTTP $status", status in 400..499)
                assertTrue(api().fetchApprovals().none { it.id == item.id })
            }
        } finally {
            call("POST", "$localUrl/api/approvals", null, """{"enabled":false}""")
        }
    }

    @Test fun agentsListAndNeedConfirmationToStartOrStop() = runBlocking {
        val agents = api().fetchAgents()
        assertTrue(agents.runs.none { it.running })
        expectApi(428) { api().startAgent("no-such-agent", "do something", confirm = "") }
        expectApi(428) { api().startAgent("no-such-agent", "do something", confirm = "start:other") }
        // Confirmed, but there is no such agent on this PC, so nothing starts.
        expectApi(400) { api().startAgent("no-such-agent", "do something") }
        expectApi(428) { api().stopAgent("ghost-run", confirm = "") }
        expectApi(404) { api().stopAgent("ghost-run") }
    }
}
