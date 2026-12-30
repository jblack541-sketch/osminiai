package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.IOException

class OwnerModelsTest {
    @Test fun confirmationsNameTheActionAndTheId() {
        assertEquals("approve:appr-1", Confirmations.approval(true, "appr-1"))
        assertEquals("deny:appr-1", Confirmations.approval(false, "appr-1"))
        assertEquals("start:codex", Confirmations.start("  codex "))
        assertEquals("stop:run-7", Confirmations.stop("run-7"))
    }

    @Test fun parsesFreeAndPaidApprovals() {
        val json = """{"ok":true,"enabled":true,"approvals":[
          {"id":"appr-1","source":"gate","kind":"delete","summary":"Delete 3 files","session":"default",
           "detail":{"count":3},"paid":false},
          {"id":"ab12","source":"modal","kind":"cloud_gpu_job","summary":"Big-model chat","paid":true,
           "estimated_cost_usd":0.2,"monthly_limit_usd":20.0,"over_limit":true,"warning":"costs money"},
          {"summary":"no id is dropped"}]}"""
        val items = OwnerParser.parseApprovals(json)
        assertEquals(2, items.size)
        val free = items[0]
        assertFalse(free.paid)
        assertEquals("default", free.session)
        assertEquals("""{"count":3}""", free.detail)
        assertNull(free.estimatedCostUsd)
        val paid = items[1]
        assertTrue(paid.paid)
        assertTrue(paid.overLimit)
        assertEquals(0.2, paid.estimatedCostUsd!!, 0.0001)
        assertEquals(20.0, paid.monthlyLimitUsd!!, 0.0001)
        assertEquals("costs money", paid.warning)
        assertNull(paid.session)
        assertNull(paid.detail)
    }

    @Test fun parsesAgentsRunsAndReporters() {
        val json = """{"ok":true,"launchers":[{"name":"Codex","launchable":true,"note":""},
          {"name":"Gemini","launchable":false,"note":"not installed"}],
          "runs":[{"id":"r1","agent":"Codex","task":"fix it","status":"running","started":5},
                  {"id":"r2","agent":"Codex","task":"old","status":"stopped","started":1}],
          "reporters":[{"agent":"Claude","state":"idle"}]}"""
        val agents = OwnerParser.parseAgents(json)
        assertEquals(listOf("Codex", "Gemini"), agents.launchers.map { it.name })
        assertTrue(agents.launchers[0].launchable)
        assertFalse(agents.launchers[1].launchable)
        assertTrue(agents.runs[0].running)
        assertFalse(agents.runs[1].running)
        assertEquals(listOf("Claude"), agents.reporters)
    }

    @Test fun parsesGeneralFiles() {
        val json = """{"ok":true,"files":[{"id":"f1","name":"report.pdf","size":1234,"mime":"application/pdf",
          "at":9,"from":"agent","bot":"helper","image":false},{"name":"no id"}]}"""
        val files = OwnerParser.parseFiles(json)
        assertEquals(1, files.size)
        assertEquals("application/pdf", files[0].mime)
        assertEquals(1234L, files[0].size)
        assertFalse(files[0].image)
    }

    @Test fun errorTextPrefersTheServerMessage() {
        assertEquals("Explicit confirmation required", OwnerParser.errorText("""{"ok":false,"error":"Explicit confirmation required"}"""))
        assertNull(OwnerParser.errorText(""))
        assertEquals("plain text", OwnerParser.errorText("plain text"))
    }

    @Test fun messagesExplainRefusals() {
        assertEquals(
            "Refused: only the paired phone can do this",
            OwnerParser.message(ApiException(403, "HTTP 403")),
        )
        val grantMsg = "Phone approvals and agent controls are not enabled on your computer."
        assertEquals(grantMsg, OwnerParser.message(ApiException(403, "HTTP 403", grantMsg)))
        assertTrue(OwnerParser.message(ApiException(428, "HTTP 428")).contains("confirmation"))
        assertEquals("over the limit", OwnerParser.message(ApiException(409, "HTTP 409", "over the limit")))
        val wrapped = HostFailures(listOf("http://pc" to ApiException(409, "HTTP 409", "over the limit")))
        assertEquals("over the limit", OwnerParser.message(wrapped))
    }

    @Test fun uploadRulesMirrorThePcChecks() {
        assertNull(UploadRules.problem("report.pdf", 1000))
        assertNull(UploadRules.problem("archive.zip", UploadRules.MAX_BYTES.toLong()))
        assertNotNull(UploadRules.problem("report.pdf", 0))
        assertNotNull(UploadRules.problem("big.bin", UploadRules.MAX_BYTES + 1L))
        assertNotNull(UploadRules.problem("setup.EXE", 10))
        assertNotNull(UploadRules.problem("run.sh", 10))
        assertNotNull(UploadRules.problem("run.zsh", 10))
        assertNotNull(UploadRules.problem("script.py", 10))
        assertNotNull(UploadRules.problem("payload.js", 10))
        assertNotNull(UploadRules.problem("app.apk", 10))
    }

    @Test fun localNamesAreNeverPaths() {
        assertEquals("passwd.txt", UploadRules.safeLocalName("../../etc/passwd.txt"))
        assertEquals("evil.txt", UploadRules.safeLocalName("C:\\temp\\evil.txt"))
        assertEquals("download.bin", UploadRules.safeLocalName("..."))
        assertEquals("download.bin", UploadRules.safeLocalName(""))
        assertEquals("a b.pdf", UploadRules.safeLocalName("a b.pdf"))
    }

    @Test fun readLimitedStopsOversizeInput() {
        assertEquals(5, UploadRules.readLimited(ByteArrayInputStream(ByteArray(5)), 10).size)
        try {
            UploadRules.readLimited(ByteArrayInputStream(ByteArray(50)), 10)
            fail("expected IOException")
        } catch (e: IOException) {
            assertTrue(e.message!!.contains("8 MB"))
        }
    }
}
