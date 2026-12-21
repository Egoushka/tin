package io.github.egoushka.tin

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.os.SystemClock
import android.text.TextPaint
import android.text.TextUtils
import android.util.TypedValue
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import org.json.JSONObject
import kotlin.math.abs
import kotlin.math.min
import kotlin.math.sin

/**
 * Native Presence renderer for the tin app. It draws only its own rounded card and a bounded set of shapes in the
 * Living Bento palette, never system dialogs or payment UI. The core sends a pure render plan (colors, shape/text
 * or a compiled scene, reply, motion already resolved for reduced motion, DND and dark/light), and this view
 * replays it. Scenes are drawn by [PresenceScene] after the core validated every primitive and bound.
 */
class PresenceView(context: Context) : View(context) {
    interface Listener {
        fun onAction(id: String, action: String, value: String?)
    }

    var listener: Listener? = null
    private var plan: JSONObject? = null
    private var startedAt = SystemClock.uptimeMillis()
    private var choiceRects: List<Pair<RectF, String>> = emptyList()
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val textPaint = TextPaint(Paint.ANTI_ALIAS_FLAG)

    fun setPlan(next: JSONObject?) {
        val previous = plan?.optString("id")
        plan = next
        val id = next?.optString("id")
        if (next != null && id != previous && next.optBoolean("haptics", false)) {
            performHapticFeedback(HapticFeedbackConstants.CONFIRM)
        }
        if (id != previous) {
            startedAt = SystemClock.uptimeMillis()
            val label = next?.optString("text").orEmpty()
            contentDescription = label.ifBlank { "Presence" }
        }
        choiceRects = emptyList()
        invalidate()
    }

    fun currentId(): String? = plan?.optString("id")?.takeIf { it.isNotEmpty() }

    override fun onDraw(canvas: Canvas) {
        val p = plan
        if (p == null) {
            choiceRects = emptyList()
            return
        }
        val colors = p.optJSONObject("colors") ?: JSONObject()
        val bg = presenceColor(colors.optString("bg", "#FBE4D6"))
        val ink = presenceColor(colors.optString("ink", "#1E1A2E"))
        val muted = presenceColor(colors.optString("muted", "#5E5873"))
        val surface = presenceColor(colors.optString("surface", "#FFFFFFB8"))
        val edge = presenceColor(colors.optString("edge", "#1E1A2E14"))
        val accent = presenceColor(p.optString("accent_color", colors.optString("accent", "#4B3FD8")))

        canvas.drawColor(bg)
        val pad = dp(12f)
        val card = RectF(pad, pad, width - pad, height - pad)
        val radius = dp(28f)
        paint.style = Paint.Style.FILL
        paint.color = surface
        canvas.drawRoundRect(card, radius, radius, paint)
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = dp(1f)
        paint.color = edge
        canvas.drawRoundRect(card, radius, radius, paint)

        val inner = card.width() - dp(32f)
        val centerX = card.centerX()
        val motion = p.optJSONObject("motion") ?: JSONObject()
        val animated = motion.optBoolean("animated", false)
        val loop = motion.optBoolean("loop", false)
        val duration = motion.optLong("duration_ms", 1200).coerceIn(100L, 10_000L)
        val elapsed = SystemClock.uptimeMillis() - startedAt
        val text = p.optString("text", "")
        val reply = p.optJSONObject("reply")
        val actions = reply?.optJSONArray("actions")
        val choices = reply?.optJSONArray("choices")
        val hasChoose = actions != null && (0 until actions.length()).any { actions.optString(it) == "choose" }
        val scene = p.optJSONObject("scene")

        val textY: Float
        if (scene != null) {
            val reserveText = if (text.isNotBlank()) dp(34f) else 0f
            val reserveReply = when {
                reply == null -> 0f
                choices != null && choices.length() > 2 -> dp(112f)
                else -> dp(74f)
            }
            val sceneRect = RectF(
                card.left + dp(12f),
                card.top + dp(12f),
                card.right - dp(12f),
                card.bottom - dp(12f) - reserveText - reserveReply,
            )
            if (sceneRect.width() > dp(24f) && sceneRect.height() > dp(24f)) {
                // A non-looping scene settles on every animation's final pose once its cycle ends.
                val moving = animated && (loop || elapsed < duration)
                PresenceScene.draw(canvas, scene, sceneRect, elapsed, moving, paint)
            }
            textY = sceneRect.bottom + dp(24f)
        } else {
            val shapeY = card.top + card.height() * 0.33f
            val shapeR = min(card.width(), card.height()) * 0.12f
            val rawPhase = if (animated) {
                if (loop) (elapsed % duration).toFloat() / duration else (elapsed.coerceAtMost(duration)).toFloat() / duration
            } else {
                0.25f
            }
            val phase = if (animated) rawPhase else 0.25f
            drawShape(canvas, p.optString("shape", "orb"), centerX, shapeY, shapeR, accent, phase, animated)
            textY = shapeY + shapeR * 2.2f
        }
        if (animated && (loop || elapsed < duration)) postInvalidateOnAnimation()

        if (text.isNotEmpty()) {
            paint.style = Paint.Style.FILL
            paint.color = ink
            textPaint.color = ink
            textPaint.textAlign = Paint.Align.CENTER
            textPaint.textSize = sp(20f)
            val maxTextWidth = inner.coerceAtLeast(dp(40f))
            while (textPaint.textSize > sp(12f) && textPaint.measureText(text) > maxTextWidth) {
                textPaint.textSize -= sp(1f)
            }
            val shown = TextUtils.ellipsize(text, textPaint, maxTextWidth, TextUtils.TruncateAt.END).toString()
            canvas.drawText(shown, centerX, textY, textPaint)
        }

        val rects = ArrayList<Pair<RectF, String>>()
        if (hasChoose && choices != null && choices.length() > 0) {
            val chipHeight = dp(38f)
            val gap = dp(8f)
            val top = textY + dp(20f)
            val cols = 2
            val cellWidth = (card.width() - dp(40f) - gap) / cols
            for (i in 0 until choices.length()) {
                val label = choices.optString(i)
                val col = i % cols
                val row = i / cols
                val left = card.left + dp(20f) + col * (cellWidth + gap)
                val r = RectF(left, top + row * (chipHeight + gap), left + cellWidth, top + row * (chipHeight + gap) + chipHeight)
                if (r.bottom > card.bottom - dp(16f)) break
                paint.style = Paint.Style.FILL
                paint.color = edge
                canvas.drawRoundRect(r, dp(12f), dp(12f), paint)
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = dp(1f)
                paint.color = accent
                canvas.drawRoundRect(r, dp(12f), dp(12f), paint)
                paint.style = Paint.Style.FILL
                paint.color = ink
                textPaint.textSize = sp(14f)
                val fit = TextUtils.ellipsize(label, textPaint, r.width() - dp(16f), TextUtils.TruncateAt.END).toString()
                val baseline = r.centerY() - (textPaint.ascent() + textPaint.descent()) / 2f
                canvas.drawText(fit, r.centerX(), baseline, textPaint)
                rects.add(r to label)
            }
        } else if (actions != null && (0 until actions.length()).any { actions.optString(it) == "tap" }) {
            paint.color = muted
            textPaint.color = muted
            textPaint.textSize = sp(13f)
            canvas.drawText("tap to answer", centerX, textY + dp(28f), textPaint)
        }
        choiceRects = rects
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val p = plan ?: return false
        if (event.action != MotionEvent.ACTION_UP) return event.action == MotionEvent.ACTION_DOWN
        val id = p.optString("id")
        val reply = p.optJSONObject("reply") ?: return true
        val actions = reply.optJSONArray("actions") ?: return true
        for ((rect, label) in choiceRects) {
            if (rect.contains(event.x, event.y)) {
                listener?.onAction(id, "choose", label)
                return true
            }
        }
        if ((0 until actions.length()).any { actions.optString(it) == "tap" }) {
            listener?.onAction(id, "tap", null)
        }
        return true
    }

    private fun drawShape(canvas: Canvas, shape: String, cx: Float, cy: Float, r: Float, accent: Int, phase: Float, animated: Boolean) {
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = r * 0.18f
        paint.strokeCap = Paint.Cap.ROUND
        paint.color = accent
        paint.alpha = 255
        val tau = (Math.PI * 2).toFloat()
        when (shape) {
            "ring" -> {
                val pulse = if (animated) sin(phase * tau) * 0.18f else 0f
                canvas.drawCircle(cx, cy, r * (1f + pulse), paint)
            }
            "bars" -> {
                val gap = r * 0.55f
                for (i in -1..1) {
                    val height = r * (0.9f + 0.55f * abs(sin(phase * tau + i * 1.4f)))
                    val x = cx + i * gap
                    canvas.drawLine(x, cy - height, x, cy + height, paint)
                }
            }
            "pulse" -> {
                for (k in 0..1) {
                    val t = ((phase + k * 0.5f) % 1f + 1f) % 1f
                    paint.alpha = ((1f - t) * 255f).toInt().coerceIn(40, 255)
                    canvas.drawCircle(cx, cy, r * (0.55f + t * 0.85f), paint)
                }
                paint.alpha = 255
            }
            "check" -> {
                val path = Path()
                path.moveTo(cx - r * 0.85f, cy + r * 0.05f)
                path.lineTo(cx - r * 0.2f, cy + r * 0.65f)
                path.lineTo(cx + r * 0.9f, cy - r * 0.65f)
                canvas.drawPath(path, paint)
            }
            "cross" -> {
                val d = r * 0.65f
                canvas.drawLine(cx - d, cy - d, cx + d, cy + d, paint)
                canvas.drawLine(cx + d, cy - d, cx - d, cy + d, paint)
            }
            "wave" -> {
                val path = Path()
                val steps = 24
                for (i in 0..steps) {
                    val x = cx - r + (2f * r * i / steps)
                    val y = cy + sin(phase * tau + i * 0.5f) * r * 0.45f
                    if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
                }
                canvas.drawPath(path, paint)
            }
            else -> { // orb
                val pulse = if (animated) sin(phase * tau) * 0.12f else 0f
                paint.style = Paint.Style.FILL
                canvas.drawCircle(cx, cy, r * (0.9f + pulse), paint)
            }
        }
        paint.alpha = 255
        paint.style = Paint.Style.FILL
    }

    private fun dp(v: Float): Float = v * resources.displayMetrics.density
    private fun sp(v: Float): Float = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_SP, v, resources.displayMetrics)
}
