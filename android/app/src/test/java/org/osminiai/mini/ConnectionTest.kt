package org.osminiai.mini

import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.test.runTest
import org.junit.Assert.*
import org.junit.Test

class ConnectionTest {
    @Test fun postAndFallbackAreMutuallyExclusive() {
        val connected = AttemptGate()
        assertTrue(connected.beginPost())
        assertFalse(connected.allowFallback())
        assertFalse(connected.beginPost())

        val timedOut = AttemptGate()
        assertTrue(timedOut.allowFallback())
        assertFalse(timedOut.beginPost())
    }

    @Test fun concurrentLookupsShareScanAndRespectExpiryAndPairing() = runTest {
        var now = 0L
        val cache = DiscoveryCache { now }
        val config = PairingConfig("http://10.0.0.1", "token")
        var scans = 0
        suspend fun lookup(pair: PairingConfig = config) = cache.get(pair) {
            scans++
            delay(10)
            if (scans == 1) emptyList() else listOf(PhoneService(pair.host, null))
        }
        val concurrent = async { lookup() }
        assertTrue(lookup().isEmpty())
        assertTrue(concurrent.await().isEmpty())
        now = 9999
        assertTrue(lookup().isEmpty())
        now++
        assertEquals(1, lookup().size)
        now = 29999
        lookup()
        assertEquals(2, scans)
        now++
        lookup()
        assertEquals(3, scans)
        lookup(config.copy(token = "new"))
        assertEquals(4, scans)
    }
}
