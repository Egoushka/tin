package io.github.egoushka.tin

import android.net.LocalSocket
import android.net.LocalSocketAddress
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.IOException
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.nio.charset.StandardCharsets

/**
 * Connects the app's Presence renderer to the shared @tin-presence host in the shell process. The state host is
 * owned by `tin serve` or `tin agent` (whichever started first), and both run as the shell user, the same uid as
 * this Shizuku service, so the peer-uid check accepts this one client.
 */
class PresenceBridge {
    private var socket: LocalSocket? = null
    private var reader: BufferedReader? = null
    private var writer: BufferedWriter? = null

    @Synchronized
    fun request(line: String): String {
        // The wire is one JSON object per line; a newline in a caller's text would split the frame.
        val clean = line.replace('\n', ' ').replace('\r', ' ')
        return try {
            exchange(clean)
        } catch (e: Exception) {
            close()
            try {
                exchange(clean)
            } catch (e2: Exception) {
                error("presence bridge: ${e2.message ?: e2.javaClass.simpleName}")
            }
        }
    }

    private fun exchange(line: String): String {
        if (socket == null) connect()
        val w = writer ?: throw IOException("not connected")
        val r = reader ?: throw IOException("not connected")
        w.write(line)
        w.newLine()
        w.flush()
        return r.readLine() ?: throw IOException("presence host closed")
    }

    private fun connect() {
        close()
        val s = LocalSocket()
        s.connect(LocalSocketAddress(SOCKET, LocalSocketAddress.Namespace.ABSTRACT))
        s.setSoTimeout(5_000)
        socket = s
        reader = BufferedReader(InputStreamReader(s.inputStream, StandardCharsets.UTF_8))
        writer = BufferedWriter(OutputStreamWriter(s.outputStream, StandardCharsets.UTF_8))
    }

    private fun close() {
        try { reader?.close() } catch (_: Exception) {}
        try { writer?.close() } catch (_: Exception) {}
        try { socket?.close() } catch (_: Exception) {}
        reader = null
        writer = null
        socket = null
    }

    private fun error(message: String): String {
        val escaped = message.replace("\\", "\\\\").replace("\"", "\\\"").replace("\n", " ")
        return """{"ok":false,"error":"$escaped"}"""
    }

    companion object {
        const val SOCKET = "tin-presence"
    }
}
