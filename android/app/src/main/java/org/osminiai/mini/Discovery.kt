package org.osminiai.mini

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withTimeoutOrNull
import java.net.Inet4Address
import kotlin.coroutines.resume

data class PhoneService(val url: String, val id: String?)

private const val TYPE = "_osminiai._tcp."

// Older Android releases allow only one outstanding resolve at a time.
@Suppress("DEPRECATION")
private suspend fun NsdManager.resolve(service: NsdServiceInfo) =
    suspendCancellableCoroutine<List<PhoneService>> { continuation ->
        resolveService(service, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, code: Int) = continuation.resume(emptyList())
            override fun onServiceResolved(info: NsdServiceInfo) {
                val addresses = if (android.os.Build.VERSION.SDK_INT >= 34) info.hostAddresses
                    else listOfNotNull(info.host)
                val id = info.attributes["id"]?.decodeToString()
                val services = addresses.filterIsInstance<Inet4Address>()
                    .filter { info.port in 1..65535 && !it.isAnyLocalAddress && !it.isLoopbackAddress &&
                        !it.isLinkLocalAddress && !it.isMulticastAddress }
                    .map { PhoneService("http://${it.hostAddress}:${info.port}", id) }
                continuation.resume(services)
            }
        })
    }

internal class DiscoveryCache(private val now: () -> Long) {
    private val mutex = Mutex()
    private var pairing: PairingConfig? = null
    private var services = emptyList<PhoneService>()
    private var expires = 0L

    suspend fun get(config: PairingConfig, scan: suspend () -> List<PhoneService>) = mutex.withLock {
        if (pairing != config || now() >= expires) {
            services = scan()
            pairing = config
            expires = now() + if (services.isEmpty()) 10_000L else 20_000L
        }
        services
    }
}

private fun newCache() = DiscoveryCache { android.os.SystemClock.elapsedRealtime() }

@Volatile private var cache = newCache()

internal fun clearDiscoveryCache() {
    // An in-flight scan can only populate the old cache.
    cache = newCache()
}

suspend fun discover(app: Context, config: PairingConfig): List<PhoneService> =
    cache.get(config) { scanServices(app, config) }

private suspend fun scanServices(app: Context, config: PairingConfig): List<PhoneService> {
    if (config.token.isBlank()) return emptyList()
    val results = mutableListOf<PhoneService>()
    val queue = Channel<NsdServiceInfo>(32)
    val listener = object : NsdManager.DiscoveryListener {
        override fun onServiceFound(info: NsdServiceInfo) {
            if (info.serviceType.trim('.') == TYPE.trim('.')) queue.trySend(info)
        }
        override fun onStartDiscoveryFailed(type: String, code: Int) { queue.close() }
        override fun onDiscoveryStopped(type: String) { queue.close() }
        override fun onStopDiscoveryFailed(type: String, code: Int) = Unit
        override fun onDiscoveryStarted(type: String) = Unit
        override fun onServiceLost(info: NsdServiceInfo) = Unit
    }
    try {
        withTimeoutOrNull(3000L) {
            val nsd = app.getSystemService(NsdManager::class.java) ?: return@withTimeoutOrNull
            val wifi = app.getSystemService(WifiManager::class.java) ?: return@withTimeoutOrNull
            val lock = wifi.createMulticastLock("MiniDiscovery")
            lock.acquire()
            try {
                nsd.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
                suspend fun collect(first: Boolean) {
                    for (service in queue) {
                        results += nsd.resolve(service).filter {
                            config.instanceId == null || it.id == config.instanceId
                        }
                        if (first && results.isNotEmpty()) return
                    }
                }
                collect(first = true)
                if (results.isNotEmpty()) withTimeoutOrNull(400L) { collect(first = false) }
            } finally {
                // All cleanup is synchronous, even on cancellation.
                queue.close()
                runCatching { nsd.stopServiceDiscovery(listener) }
                if (lock.isHeld) lock.release()
            }
        }
    } catch (e: CancellationException) {
        throw e
    } catch (_: Exception) {
        // Discovery is optional on devices without multicast support.
    }
    return results
}
