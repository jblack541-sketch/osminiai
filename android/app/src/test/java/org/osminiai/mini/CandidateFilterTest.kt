package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CandidateFilterTest {
    @Test
    fun dropsLoopbackFromInvite() {
        val cfg = PairingConfig(
            "http://100.101.102.103:7429",
            "t",
            listOf("http://10.0.0.5:7429", "http://127.0.0.1:7429", "http://localhost:7429", "http://0.0.0.0:7429", "http://169.254.1.1:7429"),
        )
        assertEquals(listOf("http://10.0.0.5:7429", "http://100.101.102.103:7429"), cfg.candidates)
    }

    @Test
    fun keepsRealAddresses() {
        assertFalse(PairingConfig.isUnreachableFromPhone("http://100.101.102.103:7429"))
        assertFalse(PairingConfig.isUnreachableFromPhone("http://10.0.0.5:7429"))
        assertFalse(PairingConfig.isUnreachableFromPhone("http://my-pc.tailnet.ts.net:7429"))
        assertTrue(PairingConfig.isUnreachableFromPhone("http://127.0.0.1:7429"))
        assertTrue(PairingConfig.isUnreachableFromPhone("http://[::1]:7429"))
    }

    @Test
    fun mergesMatchingDiscoveryAndRemembersSuccess() {
        val tail = "http://my-pc.ts.net:7429"
        val lan = "http://192.168.1.20:7429"
        val fresh = "http://192.168.1.21:7429"
        val config = PairingConfig(tail, "t", listOf(lan), "paired")
        val found = listOf(PhoneService(fresh, "paired"), PhoneService(lan, "paired"),
            PhoneService("http://192.168.1.22:7429", "other"))
        assertEquals(listOf(fresh, lan, tail), config.merge(found))
        assertEquals(listOf(tail, fresh, lan), config.copy(worked = true).merge(found))
        assertEquals(4, config.copy(instanceId = null).merge(found).size)
    }

    @Test
    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    fun totalTimeoutIncludesBothAddresses() = kotlinx.coroutines.test.runTest {
        val config = PairingConfig("http://10.0.0.5", "t", listOf("http://my-pc.ts.net"))
        try {
            TeamApi(config).withFallback(config, null) { _, _ -> kotlinx.coroutines.delay(30000) }
            throw AssertionError("Expected timeout")
        } catch (e: HostFailures) {
            assertTrue(e.overall)
            assertEquals(config.candidates, e.failures.map { it.first })
            assertEquals(20000L, testScheduler.currentTime)
        }
    }
}
