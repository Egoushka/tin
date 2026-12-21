package io.github.egoushka.tin

import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.min

/** Living Bento tokens are CSS #RRGGBBAA, whereas Android Color.parseColor expects #AARRGGBB. */
internal fun presenceColor(value: String): Int {
    if (value.length == 9 && value[0] == '#') {
        return runCatching {
            val r = value.substring(1, 3).toInt(16)
            val g = value.substring(3, 5).toInt(16)
            val b = value.substring(5, 7).toInt(16)
            val a = value.substring(7, 9).toInt(16)
            Color.argb(a, r, g, b)
        }.getOrDefault(Color.BLACK)
    }
    return runCatching { Color.parseColor(value) }.getOrDefault(Color.BLACK)
}

/**
 * Sandboxed renderer for the Presence scene DSL. The Rust core already validated and compiled the scene into a
 * bounded render plan (palette tokens resolved to hex, springs sampled into keyframes); this view never runs
 * scripts or loads fonts, caps every array again so a malformed plan cannot loop forever, and draws only its own
 * Canvas primitives. Reduced motion and DND arrive as `animated=false`, which renders every animation's final pose.
 */
internal object PresenceScene {
    private const val MAX_PRIMITIVES = 24
    private const val MAX_POINTS = 32
    private const val MAX_TRACKS = 4
    private const val MAX_KEYS = 8

    private class Pose(
        var opacity: Float = 1f,
        var scale: Float = 1f,
        var rotate: Float = 0f,
        var translateX: Float = 0f,
        var translateY: Float = 0f,
        var trim: Float = 1f,
    )

    fun draw(canvas: Canvas, scene: JSONObject, rect: RectF, elapsedMs: Long, animated: Boolean, paint: Paint) {
        if (rect.width() <= 0f || rect.height() <= 0f) return
        val constraints = scene.optJSONObject("constraints") ?: JSONObject()
        val fit = constraints.optString("fit", "contain")
        val align = constraints.optString("align", "center")
        val safe = finite(constraints.optDouble("safe_area", 6.0), 6.0).toFloat().coerceIn(0f, 20f)
        val inset = min(rect.width(), rect.height()) * (safe / 100f)
        val inner = RectF(rect.left + inset, rect.top + inset, rect.right - inset, rect.bottom - inset)
        if (inner.width() <= 0f || inner.height() <= 0f) return

        val sx: Float
        val sy: Float
        val left: Float
        val top: Float
        if (fit == "fill") {
            sx = inner.width() / 100f
            sy = inner.height() / 100f
            left = inner.left
            top = inner.top
        } else {
            val side = min(inner.width(), inner.height())
            left = when (align) {
                "left" -> inner.left
                "right" -> inner.right - side
                else -> inner.left + (inner.width() - side) / 2f
            }
            top = when (align) {
                "top" -> inner.top
                "bottom" -> inner.bottom - side
                else -> inner.top + (inner.height() - side) / 2f
            }
            sx = side / 100f
            sy = side / 100f
        }
        val unit = min(sx, sy)
        val primitives = scene.optJSONArray("primitives") ?: return
        val count = min(primitives.length(), MAX_PRIMITIVES)
        for (i in 0 until count) {
            val prim = primitives.optJSONObject(i) ?: continue
            val pose = evaluate(prim.optJSONObject("animation"), elapsedMs, animated)
            when (prim.optString("type", "")) {
                "circle" -> drawCircle(canvas, prim, pose, left, top, sx, sy, unit, paint)
                "rect" -> drawRect(canvas, prim, pose, left, top, sx, sy, unit, paint)
                "line" -> drawLinePrim(canvas, prim, pose, left, top, sx, sy, unit, paint)
                "polyline" -> drawPolyline(canvas, prim, pose, left, top, sx, sy, unit, paint)
            }
        }
        paint.alpha = 255
        paint.style = Paint.Style.FILL
    }

    private fun drawCircle(
        canvas: Canvas,
        prim: JSONObject,
        pose: Pose,
        left: Float,
        top: Float,
        sx: Float,
        sy: Float,
        unit: Float,
        paint: Paint,
    ) {
        val at = point(prim.optJSONArray("at")) ?: return
        val r = finite(prim.optDouble("r", 0.0), 0.0).toFloat().coerceIn(1f, 50f)
        val cx = left + at.first * sx
        val cy = top + at.second * sy
        val rx = r * sx
        val ry = r * sy
        canvas.save()
        transform(canvas, cx, cy, pose, sx, sy)
        val oval = RectF(cx - rx, cy - ry, cx + rx, cy + ry)
        drawShape(canvas, oval, 0f, true, prim, pose, unit, paint)
        canvas.restore()
    }

    private fun drawRect(
        canvas: Canvas,
        prim: JSONObject,
        pose: Pose,
        left: Float,
        top: Float,
        sx: Float,
        sy: Float,
        unit: Float,
        paint: Paint,
    ) {
        val at = point(prim.optJSONArray("at")) ?: return
        val size = point(prim.optJSONArray("size")) ?: return
        val w = size.first.coerceIn(1f, 100f) * sx
        val h = size.second.coerceIn(1f, 100f) * sy
        val radius = finite(prim.optDouble("radius", 0.0), 0.0).toFloat().coerceIn(0f, 50f) * unit
        val cx = left + at.first * sx
        val cy = top + at.second * sy
        canvas.save()
        transform(canvas, cx, cy, pose, sx, sy)
        val bounds = RectF(cx - w / 2f, cy - h / 2f, cx + w / 2f, cy + h / 2f)
        drawShape(canvas, bounds, radius, false, prim, pose, unit, paint)
        canvas.restore()
    }

    private fun drawShape(
        canvas: Canvas,
        bounds: RectF,
        radius: Float,
        oval: Boolean,
        prim: JSONObject,
        pose: Pose,
        unit: Float,
        paint: Paint,
    ) {
        fun drawCurrent() {
            when {
                radius > 0f -> canvas.drawRoundRect(bounds, radius, radius, paint)
                oval -> canvas.drawOval(bounds, paint)
                else -> canvas.drawRect(bounds, paint)
            }
        }
        val fill = prim.optString("fill", "none")
        if (fill != "none") {
            paint.style = Paint.Style.FILL
            setColor(paint, fill, pose.opacity)
            drawCurrent()
        }
        val stroke = prim.optString("stroke", "none")
        if (stroke != "none") {
            val width = finite(prim.optDouble("stroke_width", 1.0), 1.0).toFloat().coerceIn(0f, 8f) * unit
            if (width > 0f) {
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = width.coerceAtLeast(0.5f)
                paint.strokeCap = Paint.Cap.ROUND
                paint.strokeJoin = Paint.Join.ROUND
                setColor(paint, stroke, pose.opacity)
                drawCurrent()
            }
        }
    }

    private fun drawLinePrim(
        canvas: Canvas,
        prim: JSONObject,
        pose: Pose,
        left: Float,
        top: Float,
        sx: Float,
        sy: Float,
        unit: Float,
        paint: Paint,
    ) {
        val from = point(prim.optJSONArray("from")) ?: return
        val to = point(prim.optJSONArray("to")) ?: return
        val stroke = prim.optString("stroke", "accent")
        if (stroke == "none") return
        val width = finite(prim.optDouble("stroke_width", 1.0), 1.0).toFloat().coerceIn(0f, 8f) * unit
        if (width <= 0f) return
        val fx = left + from.first * sx
        val fy = top + from.second * sy
        val tx = left + to.first * sx
        val ty = top + to.second * sy
        val cx = (fx + tx) / 2f
        val cy = (fy + ty) / 2f
        canvas.save()
        transform(canvas, cx, cy, pose, sx, sy)
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = width.coerceAtLeast(0.5f)
        paint.strokeCap = Paint.Cap.ROUND
        paint.strokeJoin = Paint.Join.ROUND
        setColor(paint, stroke, pose.opacity)
        canvas.drawLine(fx, fy, tx, ty, paint)
        canvas.restore()
    }

    private fun drawPolyline(
        canvas: Canvas,
        prim: JSONObject,
        pose: Pose,
        left: Float,
        top: Float,
        sx: Float,
        sy: Float,
        unit: Float,
        paint: Paint,
    ) {
        val raw = prim.optJSONArray("points") ?: return
        val stroke = prim.optString("stroke", "accent")
        if (stroke == "none") return
        val width = finite(prim.optDouble("stroke_width", 1.0), 1.0).toFloat().coerceIn(0f, 8f) * unit
        if (width <= 0f) return
        val count = min(raw.length(), MAX_POINTS)
        if (count < 2) return
        val pts = ArrayList<Pair<Float, Float>>(count)
        var minX = Float.MAX_VALUE
        var minY = Float.MAX_VALUE
        var maxX = -Float.MAX_VALUE
        var maxY = -Float.MAX_VALUE
        for (i in 0 until count) {
            val p = point(raw.optJSONArray(i)) ?: continue
            val px = left + p.first * sx
            val py = top + p.second * sy
            pts.add(px to py)
            minX = min(minX, px)
            maxX = maxOf(maxX, px)
            minY = min(minY, py)
            maxY = maxOf(maxY, py)
        }
        if (pts.size < 2) return
        val closed = prim.optBoolean("closed", false)
        val cx = (minX + maxX) / 2f
        val cy = (minY + maxY) / 2f
        canvas.save()
        transform(canvas, cx, cy, pose, sx, sy)
        val trim = pose.trim.coerceIn(0f, 1f)
        if (trim > 0f) {
            val path = Path()
            if (closed && pts.size > 2) pts.add(pts[0])
            if (trim >= 1f) {
                path.moveTo(pts[0].first, pts[0].second)
                for (i in 1 until pts.size) path.lineTo(pts[i].first, pts[i].second)
                if (closed && pts.size > 2) path.close()
            } else {
                var total = 0f
                for (i in 1 until pts.size) {
                    total += kotlin.math.hypot(pts[i].first - pts[i - 1].first, pts[i].second - pts[i - 1].second)
                }
                var remaining = total * trim
                path.moveTo(pts[0].first, pts[0].second)
                for (i in 1 until pts.size) {
                    val dx = pts[i].first - pts[i - 1].first
                    val dy = pts[i].second - pts[i - 1].second
                    val len = kotlin.math.hypot(dx, dy)
                    if (len <= 0f) continue
                    if (remaining >= len) {
                        path.lineTo(pts[i].first, pts[i].second)
                        remaining -= len
                    } else {
                        val f = (remaining / len).coerceIn(0f, 1f)
                        path.lineTo(pts[i - 1].first + dx * f, pts[i - 1].second + dy * f)
                        break
                    }
                }
            }
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = width.coerceAtLeast(0.5f)
            paint.strokeCap = Paint.Cap.ROUND
            paint.strokeJoin = Paint.Join.ROUND
            setColor(paint, stroke, pose.opacity)
            canvas.drawPath(path, paint)
        }
        canvas.restore()
    }

    private fun transform(canvas: Canvas, cx: Float, cy: Float, pose: Pose, sx: Float, sy: Float) {
        canvas.translate(cx + pose.translateX * sx, cy + pose.translateY * sy)
        if (pose.rotate != 0f) canvas.rotate(pose.rotate)
        if (pose.scale != 1f) canvas.scale(pose.scale, pose.scale)
        canvas.translate(-cx, -cy)
    }

    private fun setColor(paint: Paint, hex: String, opacity: Float) {
        val c = presenceColor(hex)
        val alpha = (Color.alpha(c) / 255f * opacity.coerceIn(0f, 1f)).coerceIn(0f, 1f)
        paint.color = Color.argb((alpha * 255f).toInt(), Color.red(c), Color.green(c), Color.blue(c))
    }

    private fun evaluate(anim: JSONObject?, elapsedMs: Long, animated: Boolean): Pose {
        val pose = Pose()
        if (anim == null) return pose
        val duration = anim.optLong("duration_ms", 1200L).coerceIn(100L, 10_000L)
        val delay = anim.optLong("delay_ms", 0L).coerceIn(0L, 5_000L)
        val loop = anim.optBoolean("loop", true)
        val easing = anim.optString("easing", "linear")
        val t: Float = if (!animated) {
            1f
        } else if (elapsedMs < delay) {
            0f
        } else {
            val local = elapsedMs - delay
            val inCycle = if (loop) local % duration else local.coerceAtMost(duration)
            (inCycle.toFloat() / duration.toFloat()).coerceIn(0f, 1f)
        }
        val tracks = anim.optJSONArray("tracks") ?: return pose
        val n = min(tracks.length(), MAX_TRACKS)
        for (i in 0 until n) {
            val track = tracks.optJSONObject(i) ?: continue
            val prop = track.optString("prop", "")
            val keys = track.optJSONArray("keys") ?: continue
            val range = propRange(prop) ?: continue
            val value = interpolate(keys, t, easing, range.first, range.second)
            when (prop) {
                "opacity" -> pose.opacity = value.coerceIn(0f, 1f)
                "scale" -> pose.scale = value.coerceIn(0.1f, 4f)
                "rotate" -> pose.rotate = value.coerceIn(-360f, 360f)
                "translate_x" -> pose.translateX = value.coerceIn(-100f, 100f)
                "translate_y" -> pose.translateY = value.coerceIn(-100f, 100f)
                "trim" -> pose.trim = value.coerceIn(0f, 1f)
            }
        }
        return pose
    }

    private fun propRange(prop: String): Pair<Float, Float>? = when (prop) {
        "opacity" -> 0f to 1f
        "scale" -> 0.1f to 4f
        "rotate" -> -360f to 360f
        "translate_x", "translate_y" -> -100f to 100f
        "trim" -> 0f to 1f
        else -> null
    }

    private fun interpolate(keys: JSONArray, t: Float, easing: String, min: Float, max: Float): Float {
        val count = min(keys.length(), MAX_KEYS)
        if (count <= 0) return min
        var firstAt = 0f
        var firstVal = min
        var prevAt = 0f
        var prevVal = min
        var havePrev = false
        for (i in 0 until count) {
            val pair = keys.optJSONArray(i) ?: continue
            if (pair.length() < 2) continue
            val at = finite(pair.optDouble(0, 0.0), 0.0).toFloat().coerceIn(0f, 1f)
            val value = finite(pair.optDouble(1, min.toDouble()), min.toDouble()).toFloat().coerceIn(min, max)
            if (!havePrev) {
                firstAt = at
                firstVal = value
                prevAt = at
                prevVal = value
                havePrev = true
                if (t <= at) return value
                continue
            }
            if (t <= at) {
                val span = at - prevAt
                val local = if (span <= 0f) 1f else ((t - prevAt) / span).coerceIn(0f, 1f)
                val eased = ease(local, easing)
                return (prevVal + (value - prevVal) * eased).coerceIn(min, max)
            }
            prevAt = at
            prevVal = value
        }
        if (!havePrev) return min
        if (t <= firstAt) return firstVal
        return prevVal.coerceIn(min, max)
    }

    private fun ease(t: Float, easing: String): Float = when (easing) {
        "ease_in" -> t * t
        "ease_out" -> 1f - (1f - t) * (1f - t)
        "ease_in_out" -> if (t < 0.5f) 2f * t * t else 1f - (-2f * t + 2f) * (-2f * t + 2f) / 2f
        "step_end" -> 0f
        else -> t
    }

    private fun point(arr: JSONArray?): Pair<Float, Float>? {
        if (arr == null || arr.length() < 2) return null
        val x = finite(arr.optDouble(0, Double.NaN), Double.NaN).toFloat()
        val y = finite(arr.optDouble(1, Double.NaN), Double.NaN).toFloat()
        if (x.isNaN() || y.isNaN()) return null
        return x to y
    }

    private fun finite(value: Double, fallback: Double): Double = if (value.isFinite()) value else fallback
}
