package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.Base64

class InviteParserTest {

    private fun urlCode(json: String) =
        "osmphone1." + Base64.getUrlEncoder().withoutPadding().encodeToString(json.toByteArray())

    private fun success(r: InviteResult): PairingConfig {
        assertTrue("expected success but was $r", r is InviteResult.Success)
        return (r as InviteResult.Success).config
    }

    private fun failure(r: InviteResult): String {
        assertTrue("expected failure but was $r", r is InviteResult.Failure)
        return (r as InviteResult.Failure).message
    }

    @Test
    fun parsesValidBase64UrlInvite() {
        val cfg = success(InviteParser.parse(urlCode("""{"v":1,"urls":["http://100.101.102.103:7429"],"token":"abc123"}""")))
        assertNull(cfg.instanceId)
        assertEquals("http://100.101.102.103:7429", cfg.host)
        assertEquals("abc123", cfg.token)
        assertTrue(cfg.alternates.isEmpty())
    }

    @Test
    fun base64UrlAlphabetCharactersDecode() {
        // Token chosen so the encoded payload contains '-' / '_' characters.
        val json = """{"v":1,"urls":["http://100.64.0.1:7429"],"token":"??>>~~??>>"}"""
        val code = urlCode(json)
        assertTrue(code.contains('-') || code.contains('_'))
        assertEquals("??>>~~??>>", success(InviteParser.parse(code)).token)
    }

    @Test
    fun prefersLanAmongMultipleUrls() {
        val json = """{"id":"paired","v":1,"urls":["http://192.168.1.20:7429","http://100.88.1.2:7429","http://10.0.0.5:7429"],"token":"t"}"""
        val cfg = success(InviteParser.parse(urlCode(json)))
        assertEquals("paired", cfg.instanceId)
        assertEquals("http://192.168.1.20:7429", cfg.host)
        assertEquals(listOf("http://100.88.1.2:7429", "http://10.0.0.5:7429"), cfg.alternates)
        assertEquals(3, cfg.candidates.size)
        assertEquals(cfg.host, cfg.candidates.first())
    }

    @Test
    fun publicHundredRangeIsNotTailscale() {
        // 100.0.0.0/10 outside 100.64/10 is ordinary public space.
        val json = """{"urls":["http://100.10.0.1:7429","http://192.168.0.2:7429"],"token":"t"}"""
        assertEquals("http://100.10.0.1:7429", success(InviteParser.parse(urlCode(json))).host)
        assertTrue(InviteParser.isTailscaleIp("100.127.255.254"))
        assertFalse(InviteParser.isTailscaleIp("100.128.0.1"))
        assertFalse(InviteParser.isTailscaleIp("100.63.0.1"))
        assertFalse(InviteParser.isTailscaleIp("not.an.ip.addr"))
    }

    @Test
    fun prefersLanOverTsNet() {
        val json = """{"urls":["http://192.168.0.2:7429","http://my-pc.tail1234.ts.net:7429"],"token":"t"}"""
        assertEquals("http://192.168.0.2:7429", success(InviteParser.parse(urlCode(json))).host)
    }

    @Test
    fun acceptsStandardPaddedBase64WithAndWithoutPrefix() {
        val json = """{"v":1,"urls":["http://100.70.0.9:7429"],"token":"zz"}"""
        val std = Base64.getEncoder().encodeToString(json.toByteArray())
        assertEquals("http://100.70.0.9:7429", success(InviteParser.parse("osmphone1.$std")).host)
        assertEquals("zz", success(InviteParser.parse(std)).token)
    }

    @Test
    fun toleratesWhitespaceAndNewlinesInPastedCode() {
        val code = urlCode("""{"v":1,"urls":["http://100.70.0.9:7429"],"token":"zz"}""")
        val mangled = "  " + code.substring(0, 20) + "\n " + code.substring(20) + "\n"
        assertEquals("zz", success(InviteParser.parse(mangled)).token)
    }

    @Test
    fun parsesPlainJsonHostForm() {
        val cfg = success(InviteParser.parse("""{"host":"100.90.1.1:7429/","token":"tok"}"""))
        assertEquals("http://100.90.1.1:7429", cfg.host)
        assertEquals("tok", cfg.token)
    }

    @Test
    fun parsesPlainJsonUrlsForm() {
        val cfg = success(InviteParser.parse("""{"urls":["http://192.168.1.4:7429","http://100.100.1.1:7429"],"token":"tok"}"""))
        assertEquals("http://192.168.1.4:7429", cfg.host)
        assertEquals(listOf("http://100.100.1.1:7429"), cfg.alternates)
    }

    @Test
    fun rejectsEmptyInput() {
        failure(InviteParser.parse(""))
        failure(InviteParser.parse("   "))
        failure(InviteParser.parse(null))
    }

    @Test
    fun rejectsCorruptBase64() {
        failure(InviteParser.parse("osmphone1.!!!not base64!!!"))
        failure(InviteParser.parse("osmphone1."))
        failure(InviteParser.parse("osmphone1.a"))
    }

    @Test
    fun rejectsBase64ThatIsNotJson() {
        failure(InviteParser.parse(urlCode("hello world")))
        failure(InviteParser.parse("hello world"))
    }

    @Test
    fun rejectsTruncatedJson() {
        val code = urlCode("""{"v":1,"urls":["http://100.70.0.9:7429"],"token":"zz"}""")
        failure(InviteParser.parse(code.dropLast(10)))
        failure(InviteParser.parse("""{"host":"http://100.1.1.1:7429","token":"""))
    }

    @Test
    fun rejectsMissingToken() {
        failure(InviteParser.parse(urlCode("""{"v":1,"urls":["http://100.70.0.9:7429"]}""")))
        failure(InviteParser.parse("""{"host":"http://100.70.0.9:7429","token":""}"""))
        failure(InviteParser.parse("""{"host":"http://100.70.0.9:7429","token":null}"""))
    }

    @Test
    fun rejectsMissingOrInvalidUrls() {
        failure(InviteParser.parse(urlCode("""{"v":1,"urls":[],"token":"t"}""")))
        failure(InviteParser.parse("""{"token":"t"}"""))
        failure(InviteParser.parse("""{"urls":["ftp://100.70.0.9"],"token":"t"}"""))
    }

    @Test
    fun normalizeHost() {
        assertEquals("http://100.1.2.3:7429", InviteParser.normalizeHost("100.1.2.3:7429"))
        assertEquals("https://pc.ts.net", InviteParser.normalizeHost(" https://pc.ts.net/ "))
        assertNull(InviteParser.normalizeHost(""))
        assertNull(InviteParser.normalizeHost("ftp://x"))
        assertNull(InviteParser.normalizeHost("http://"))
    }
}
