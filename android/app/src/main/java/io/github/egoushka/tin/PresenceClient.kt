package io.github.egoushka.tin

import android.app.NotificationManager
import android.content.Context
import android.content.res.Configuration
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import org.json.JSONObject

/**
 * Polls the shared @tin-presence state for the current render environment (reduced motion, DND, dark/light) and
 * carries owner events back through the same Shizuku binder. The environment is read on every poll, so a settings
 * change applies to a live presence without restarting anything.
 */
class PresenceClient(private val context: Context) {
    @Volatile var service: ITinService? = null
    @Volatile var resumed = true
    @Volatile private var running = true
    var onState: ((JSONObject?) -> Unit)? = null
    private val main = Handler(Looper.getMainLooper())
    private val poll = Thread({ pollLoop() }, "tin-presence-poll").apply { isDaemon = true }

    fun start() {
        if (!poll.isAlive) poll.start()
    }

    fun stop() {
        running = false
        poll.interrupt()
    }

    fun sendEvent(id: String, action: String, value: String?) {
        val svc = service ?: return
        val request = JSONObject()
            .put("op", "event")
            .put("id", id)
            .put("action", action)
            .put("value", value ?: JSONObject.NULL)
            .toString()
        Thread({
            try {
                svc.presenceRequest(request)
            } catch (_: Exception) {
                // The next poll reconnects; an owner event is best-effort on a dead binder.
            }
        }, "tin-presence-event").apply { isDaemon = true }.start()
    }

    private fun pollLoop() {
        while (running) {
            if (resumed && service != null) {
                try {
                    pollOnce()
                } catch (_: Exception) {
                    // No Presence host yet or a restarting binder; poll again.
                }
            }
            try {
                Thread.sleep(250)
            } catch (_: InterruptedException) {
                return
            }
        }
    }

    private fun pollOnce() {
        val svc = service ?: return
        val env = JSONObject()
            .put("reduced_motion", reducedMotion())
            .put("dnd", dnd())
            .put("dark", dark())
        val request = JSONObject().put("op", "state").put("env", env).toString()
        val raw = svc.presenceRequest(request)
        val root = runCatching { JSONObject(raw) }.getOrNull() ?: return
        if (!root.optBoolean("ok", false)) return
        val result = root.optJSONObject("result") ?: return
        val active = result.optJSONArray("active")
        var chosen: JSONObject? = null
        if (active != null) {
            for (i in 0 until active.length()) {
                val plan = active.optJSONObject(i) ?: continue
                if (plan.optBoolean("visible", false)) {
                    chosen = plan
                    break
                }
            }
        }
        main.post { onState?.invoke(chosen) }
    }

    private fun reducedMotion(): Boolean {
        val scale = Settings.Global.getFloat(context.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
        return scale == 0f
    }

    private fun dnd(): Boolean {
        val manager = context.getSystemService(NotificationManager::class.java)
        return when (manager.currentInterruptionFilter) {
            NotificationManager.INTERRUPTION_FILTER_PRIORITY,
            NotificationManager.INTERRUPTION_FILTER_ALARMS,
            NotificationManager.INTERRUPTION_FILTER_NONE -> true
            else -> false
        }
    }

    private fun dark(): Boolean =
        (context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
}
