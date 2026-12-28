package org.osminiai.mini

import java.io.*
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.FutureTask
import kotlin.concurrent.thread
import okhttp3.Request
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class TailnetTest {
    @Test fun candidatesAndLabels() {
        val ip = "http://100.64.1.7:7429"
        val name = "http://pc.example.ts.net:7429"
        assertEquals(listOf(ip, name), tailCandidates(listOf("http://192.168.0.2", ip, ip, name)))
        assertEquals("$ip (built-in Tailscale)", tailLabel(ip))
    }

    @Test fun remoteDnsAndPort() {
        assertArrayEquals(byteArrayOf(5, 1, 0, 3, 2, 112, 99, 29, 5), Socks.connect("pc", 7429))
    }

    @Test fun consumesOnlyReply() {
        for (addr in listOf(byteArrayOf(1) + ByteArray(4), byteArrayOf(4) + ByteArray(16), byteArrayOf(3, 1, 65))) {
            val input = DataInputStream((byteArrayOf(5, 0, 0) + addr + byteArrayOf(0, 1, 42)).inputStream())
            Socks.reply(input)
            assertEquals(42, input.read())
        }
    }

    @Test(expected = IOException::class) fun rejectsFailure() {
        Socks.reply(DataInputStream(byteArrayOf(5, 4).inputStream()))
    }

    @Test(expected = EOFException::class) fun rejectsTruncatedReply() {
        Socks.reply(DataInputStream(byteArrayOf(5, 0, 0, 1).inputStream()))
    }

    @Test fun okHttpUsesAuthenticatedRemoteDns() {
        ServerSocket(0, 1, InetAddress.getByName("127.0.0.1")).use { listener ->
            listener.soTimeout = 5000
            val peer = FutureTask {
                listener.accept().use { socket ->
                    socket.soTimeout = 5000
                    val input = DataInputStream(socket.getInputStream())
                    val output = socket.getOutputStream()
                    fun expect(bytes: ByteArray) {
                        val actual = ByteArray(bytes.size)
                        input.readFully(actual)
                        assertArrayEquals(bytes, actual)
                    }
                    expect(byteArrayOf(5, 1, 2))
                    output.write(byteArrayOf(5, 2))
                    expect(byteArrayOf(1, 5) + "tsnet".toByteArray() + byteArrayOf(1, 120))
                    output.write(byteArrayOf(1, 0))
                    expect(Socks.connect("pc.example.ts.net", 7429))
                    output.write(byteArrayOf(5, 0, 0, 1) + ByteArray(6))
                    val reader = input.bufferedReader()
                    assertEquals("GET / HTTP/1.1", reader.readLine())
                    while (!reader.readLine().isNullOrEmpty()) Unit
                    output.write("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".toByteArray())
                }
            }
            thread(isDaemon = true) { peer.run() }
            val info = JSONObject().put("addr", "127.0.0.1:${listener.localPort}")
                .put("user", "tsnet").put("pass", "x")
            val req = Request.Builder().url("http://pc.example.ts.net:7429").build()
            TeamApi.client.tunnel(info, req.url.host).newCall(req).execute().use {
                assertEquals("ok", it.body?.string())
            }
            peer.get()
        }
    }
}
