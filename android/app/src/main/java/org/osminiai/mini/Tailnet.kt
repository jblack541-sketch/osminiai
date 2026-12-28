package org.osminiai.mini

import android.content.Context
import java.io.*
import java.net.*
import javax.net.SocketFactory
import kotlinx.coroutines.*
import minitailnet.Minitailnet
import okhttp3.*
import org.json.JSONObject

internal fun tailCandidates(urls: Collection<String>) = urls.distinct().filter(InviteParser::isTailnet)
internal fun tailLabel(url: String) = "$url (built-in Tailscale)"

internal object Tailnet {
    private inline fun <T> nativeCall(block: () -> T): T = try {
        block()
    } catch (e: Throwable) {
        throw IOException(e.message ?: e.javaClass.simpleName, e)
    }

    fun status(context: Context) = nativeCall {
        Minitailnet.start(File(context.filesDir, "tailnet").absolutePath)
        JSONObject(Minitailnet.statusJSON())
    }

    fun stop() = nativeCall { Minitailnet.stop() }

    suspend fun proxy(context: Context): JSONObject {
        while (true) {
            val info = status(context)
            when (info.getString("state")) {
                "running" -> return nativeCall { JSONObject(Minitailnet.proxyJSON()) }
                "needs_login" -> throw IOException("not signed in (open Mini setup → Sign in to Tailscale)")
                "starting" -> delay(200)
                else -> throw IOException(info.optString("error").ifBlank { "Node stopped" })
            }
        }
    }
}

internal object Socks {
    fun field(value: String): ByteArray {
        val bytes = value.toByteArray()
        if (bytes.size !in 1..255) throw IOException("Invalid SOCKS field length")
        return byteArrayOf(bytes.size.toByte()) + bytes
    }

    fun connect(host: String, port: Int) = byteArrayOf(5, 1, 0, 3) + field(host) +
        byteArrayOf((port shr 8).toByte(), port.toByte())

    fun reply(input: DataInputStream) {
        if (input.readUnsignedByte() != 5) throw IOException("Invalid SOCKS version")
        val code = input.readUnsignedByte()
        if (code != 0) throw IOException("SOCKS CONNECT failed ($code)")
        if (input.readUnsignedByte() != 0) throw IOException("Malformed SOCKS reply")
        val size = when (input.readUnsignedByte()) {
            1 -> 4
            3 -> input.readUnsignedByte()
            4 -> 16
            else -> throw IOException("Invalid SOCKS address")
        }
        input.readFully(ByteArray(size + 2))
    }
}

private class Tunnel(val proxyInfo: JSONObject, val host: String) : SocketFactory() {
    override fun createSocket() = object : Socket(Proxy.NO_PROXY) {
        override fun connect(endpoint: SocketAddress, timeout: Int) {
            val port = proxyInfo.getString("addr").substringAfterLast(':').toInt()
            super.connect(InetSocketAddress("127.0.0.1", port), timeout)
            soTimeout = 5000
            val input = DataInputStream(getInputStream())
            val out = getOutputStream()
            out.write(byteArrayOf(5, 1, 2))
            if (input.readUnsignedShort() != 0x0502) throw IOException("SOCKS authentication unavailable")
            out.write(byteArrayOf(1) + Socks.field(proxyInfo.getString("user")) + Socks.field(proxyInfo.getString("pass")))
            if (input.readUnsignedShort() != 0x0100) throw IOException("SOCKS authentication failed")
            out.write(Socks.connect(host, (endpoint as InetSocketAddress).port))
            Socks.reply(input)
        }
    }

    // OkHttp always creates an unconnected socket so cancellation can close it.
    override fun createSocket(h: String, p: Int): Socket = throw SocketException()
    override fun createSocket(h: InetAddress, p: Int): Socket = throw SocketException()
    override fun createSocket(h: String, p: Int, l: InetAddress, n: Int): Socket = throw SocketException()
    override fun createSocket(h: InetAddress, p: Int, l: InetAddress, n: Int): Socket = throw SocketException()
}

// The socket uses the original URL hostname. Never resolve MagicDNS on the LAN.
internal fun OkHttpClient.tunnel(info: JSONObject, host: String) = newBuilder()
    .dns(object : Dns {
        override fun lookup(hostname: String) = listOf(InetAddress.getLoopbackAddress())
    })
    .followRedirects(false)
    .socketFactory(Tunnel(info, host))
    .build()
