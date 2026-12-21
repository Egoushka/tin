package io.github.egoushka.tin

import android.content.Context
import android.os.Binder
import android.os.IBinder
import android.system.Os
import android.util.Log
import java.io.File
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.system.exitProcess

/**
 * Runs inside the process Shizuku starts as the shell user (uid 2000). Copies the tin binary out of the APK to
 * /data/local/tmp/tin/bin/tin, starts `tin serve`, and starts it again whenever it exits. When the policy has a
 * `[hub]` table it also keeps `tin agent` running, which dials the hub outbound so no adb tunnel is needed.
 */
class TinService(private val context: Context) : ITinService.Stub() {
    @Volatile private var stopped = false
    @Volatile private var child: Process? = null
    @Volatile private var agent: Process? = null
    @Volatile private var starts = 0
    @Volatile private var agentStarts = 0
    private val speech = SpeechBridge()
    private val presence = PresenceBridge()

    init {
        thread(name = "tin-supervisor", isDaemon = true) { supervise() }
        if (hasHub()) thread(name = "tin-agent-supervisor", isDaemon = true) { superviseAgent() }
        speech.start()
    }

    private fun hasHub(): Boolean = runCatching {
        POLICY.readLines().any { line ->
            val t = line.trim()
            t == "[hub]" || t.startsWith("[hub] ") || t.startsWith("[hub]\t")
        }
    }.getOrDefault(false)

    private fun supervise() {
        try {
            install()
        } catch (e: Exception) {
            Log.e(TAG, "install failed", e)
            return
        }
        while (!stopped) {
            val began = System.currentTimeMillis()
            try {
                rotateLog(LOG)
                val p = ProcessBuilder(BIN.path, "serve")
                    .redirectErrorStream(true)
                    .redirectOutput(ProcessBuilder.Redirect.appendTo(LOG))
                    .start()
                child = p
                starts++
                val code = p.waitFor()
                Log.w(TAG, "tin exited with $code")
            } catch (e: Exception) {
                Log.e(TAG, "tin failed to start", e)
            }
            // A crash right after start (say, @tin already bound by a dev copy) waits longer, so it never spins.
            val ran = System.currentTimeMillis() - began
            Thread.sleep(if (ran < 10_000) 5_000 else 1_000)
        }
    }

    private fun superviseAgent() {
        while (!stopped) {
            val began = System.currentTimeMillis()
            try {
                rotateLog(AGENT_LOG)
                val p = ProcessBuilder(BIN.path, "agent", "--policy", POLICY.path)
                    .redirectErrorStream(true)
                    .redirectOutput(ProcessBuilder.Redirect.appendTo(AGENT_LOG))
                    .start()
                agent = p
                agentStarts++
                val code = p.waitFor()
                Log.w(TAG, "tin agent exited with $code")
            } catch (e: Exception) {
                Log.e(TAG, "tin agent failed to start", e)
            }
            val ran = System.currentTimeMillis() - began
            Thread.sleep(if (ran < 10_000) 5_000 else 1_000)
        }
    }

    /**
     * Writes the binary next to its final path and renames it over, so a running copy is never written to. Shizuku
     * starts this process with umask 0, so every mode is set explicitly: only shell may read the policy or swap the
     * binary.
     */
    private fun install() {
        val src = File(context.applicationInfo.nativeLibraryDir, "libtin.so")
        val bin = BIN.parentFile!!
        bin.mkdirs()
        Os.chmod(bin.parent!!, 0b111_000_000)
        Os.chmod(bin.path, 0b111_000_000)
        val tmp = File(bin, "tin.new")
        src.copyTo(tmp, overwrite = true)
        Os.chmod(tmp.path, 0b111_000_000)
        check(tmp.renameTo(BIN)) { "rename $tmp to $BIN" }
    }

    private fun rotateLog(file: File) {
        if (file.length() > 1 shl 20) file.renameTo(File(file.parentFile, file.name + ".1"))
        file.createNewFile()
        Os.chmod(file.path, 0b110_000_000)
    }

    override fun status(): String =
        "alive=${child?.isAlive ?: false} starts=$starts agent=${agent?.isAlive ?: false} agent_starts=$agentStarts"

    override fun stopControl() {
        thread(name = "tin-stop", isDaemon = true) {
            try {
                val p = ProcessBuilder(BIN.path, "stop", "--socket", "tin-agent")
                    .redirectErrorStream(true)
                    .start()
                p.waitFor(5, TimeUnit.SECONDS)
            } catch (e: Exception) {
                Log.e(TAG, "tin stop failed", e)
            }
        }
    }

    override fun setSpeech(binder: IBinder?) = speech.set(binder)

    override fun presenceRequest(line: String): String {
        val uid = Binder.getCallingUid()
        val own = context.applicationInfo.uid
        if (uid != 0 && uid != SHELL_UID && uid != own) {
            return """{"ok":false,"error":"caller uid $uid refused"}"""
        }
        return presence.request(line)
    }

    override fun destroy() {
        stopped = true
        child?.destroy()
        agent?.destroy()
        exitProcess(0)
    }

    companion object {
        private const val TAG = "tin"
        private const val SHELL_UID = 2000
        private val BIN = File("/data/local/tmp/tin/bin/tin")
        private val POLICY = File("/data/local/tmp/tin/policy.toml")
        private val LOG = File("/data/local/tmp/tin/tin.log")
        private val AGENT_LOG = File("/data/local/tmp/tin/agent.log")
    }
}
