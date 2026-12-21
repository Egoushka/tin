package io.github.egoushka.tin

import android.Manifest
import android.app.Activity
import android.content.ComponentName
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.os.Bundle
import android.os.IBinder
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import rikka.shizuku.Shizuku

/** Asks Shizuku for permission once, then binds the user service that keeps `tin serve` (and `tin agent`) running. */
class MainActivity : Activity() {
    private lateinit var text: TextView
    private lateinit var stop: Button
    private lateinit var voice: Button
    private lateinit var presenceView: PresenceView
    private lateinit var presenceClient: PresenceClient

    private val args = Shizuku.UserServiceArgs(ComponentName(BuildConfig.APPLICATION_ID, TinService::class.java.name))
        .daemon(true)
        .processNameSuffix("tin")
        .debuggable(BuildConfig.DEBUG)
        .version(BuildConfig.VERSION_CODE)

    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val service = ITinService.Stub.asInterface(binder)
            tin = service
            presenceClient.service = service
            handSpeech()
            stop.isEnabled = true
            // The service starts tin on a background thread; ask again shortly so the pid is filled in.
            text.postDelayed({ show("bridge running: ${runCatching { service.status() }.getOrElse { it.toString() }}") }, 1_000)
        }

        override fun onServiceDisconnected(name: ComponentName) {
            stop.isEnabled = false
            presenceClient.service = null
            show("bridge service stopped")
        }
    }

    @Volatile private var tin: ITinService? = null
    @Volatile private var speech: IBinder? = null

    // SpeechService is in this process, so its ISpeech binder is a local object that Binder can pass to TinService.
    private val speechConnection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            speech = binder
            handSpeech()
        }

        override fun onServiceDisconnected(name: ComponentName) {
            speech = null
        }
    }

    private fun handSpeech() {
        val t = tin ?: return
        val s = speech ?: return
        runCatching { t.setSpeech(s) }.onFailure { show("speech hand-over failed: $it") }
    }

    private val permissionListener = Shizuku.OnRequestPermissionResultListener { _, result ->
        if (result == PackageManager.PERMISSION_GRANTED) bind() else show("Shizuku permission denied")
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val layout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(48, 96, 48, 48)
        }
        text = TextView(this).apply { textSize = 16f }
        stop = Button(this).apply {
            text = "Stop control leases"
            isEnabled = false
            setOnClickListener {
                runCatching { tin?.stopControl() }.onFailure { show("stop failed: $it") }
                show("stopping active control leases…")
            }
        }
        voice = Button(this).apply {
            text = "Answer by voice"
            visibility = View.GONE
            setOnClickListener { answerByVoice() }
        }
        presenceClient = PresenceClient(this)
        presenceView = PresenceView(this).apply {
            listener = object : PresenceView.Listener {
                override fun onAction(id: String, action: String, value: String?) {
                    presenceClient.sendEvent(id, action, value)
                }
            }
        }
        presenceClient.onState = { plan ->
            presenceView.setPlan(plan)
            val actions = plan?.optJSONObject("reply")?.optJSONArray("actions")
            val hasVoice = actions != null && (0 until actions.length()).any { actions.optString(it) == "voice" }
            voice.visibility = if (hasVoice) View.VISIBLE else View.GONE
        }
        layout.addView(text)
        layout.addView(stop)
        layout.addView(voice)
        layout.addView(presenceView, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
        setContentView(layout)
        Shizuku.addRequestPermissionResultListener(permissionListener)
        presenceClient.start()
        startSpeech()
        when {
            !Shizuku.pingBinder() -> show("Shizuku is not running. Start it, then reopen tin.")
            Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED -> bind()
            else -> Shizuku.requestPermission(REQUEST_CODE)
        }
    }

    private fun answerByVoice() {
        val id = presenceView.currentId() ?: return
        val binder = speech
        if (binder == null) {
            show("speech service not ready")
            return
        }
        voice.isEnabled = false
        show("listening…")
        Thread({
            val raw = runCatching { ISpeech.Stub.asInterface(binder).handle("{\"op\":\"transcribe\"}") }.getOrNull()
            val reply = raw?.let { runCatching { JSONObject(it) }.getOrNull() }
            val heard = if (reply?.optBoolean("ok", false) == true) reply.optString("text").takeIf { it.isNotBlank() } else null
            val error = reply?.optString("error").orEmpty().ifBlank { "speech unavailable" }
            runOnUiThread {
                voice.isEnabled = true
                if (heard == null) {
                    show("voice: $error")
                } else {
                    show("heard you")
                    presenceClient.sendEvent(id, "voice", heard)
                }
            }
        }, "tin-presence-voice").apply { isDaemon = true }.start()
    }

    /** Speech needs the mic and notification permissions; the service has to start while this screen is visible. */
    private fun startSpeech() {
        val missing = arrayOf(SpeechService.PERMISSION, Manifest.permission.POST_NOTIFICATIONS)
            .filter { checkSelfPermission(it) != PackageManager.PERMISSION_GRANTED }
        if (missing.isNotEmpty()) return requestPermissions(missing.toTypedArray(), SPEECH_REQUEST)
        startForegroundService(Intent(this, SpeechService::class.java))
        bindService(Intent(this, SpeechService::class.java), speechConnection, BIND_AUTO_CREATE)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, results)
        if (requestCode == SPEECH_REQUEST && checkSelfPermission(SpeechService.PERMISSION) == PackageManager.PERMISSION_GRANTED) {
            startSpeech()
        }
    }

    override fun onResume() {
        super.onResume()
        presenceClient.resumed = true
    }

    override fun onPause() {
        presenceClient.resumed = false
        super.onPause()
    }

    override fun onDestroy() {
        Shizuku.removeRequestPermissionResultListener(permissionListener)
        presenceClient.stop()
        presenceClient.service = null
        if (speech != null) unbindService(speechConnection)
        super.onDestroy()
    }

    // daemon(true) keeps the service alive after this activity and its process are gone.
    private fun bind() {
        show("starting bridge…")
        Shizuku.bindUserService(args, connection)
    }

    private fun show(message: String) = runOnUiThread { text.text = message }

    private companion object {
        const val REQUEST_CODE = 1
        const val SPEECH_REQUEST = 2
    }
}
