package org.osminiai.mini

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.SweepGradient
import android.graphics.Typeface
import android.view.View
import android.view.animation.LinearInterpolator

private const val PURPLE = 0xFF9B6BFF.toInt()
private const val TEAL = 0xFF2DD4BF.toInt()

private fun Context.dp(v: Float) = v * resources.displayMetrics.density

/** 64dp circular Mini avatar with glow border, unread badge and speaking rings. */
@SuppressLint("ViewConstructor")
class BubbleView(context: Context) : View(context) {
    val avatarSize = context.dp(64f)
    val padding = context.dp(14f)
    val windowSize = (avatarSize + padding * 2).toInt()

    private val avatar: Bitmap = BitmapFactory.decodeResource(resources, R.drawable.mini_avatar)
    private val bgPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0xFF1B1730.toInt() }
    private val bitmapPaint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    private val ringPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = context.dp(2.5f) }
    private val glowPaint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val pulsePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = context.dp(2f) }
    private val badgePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = 0xFFEF4444.toInt() }
    private val badgeStroke = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE; color = 0xFF0E0C1A.toInt(); strokeWidth = context.dp(2f)
    }
    private val badgeText = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE; textAlign = Paint.Align.CENTER; textSize = context.dp(11f); typeface = Typeface.DEFAULT_BOLD
    }
    private val clip = RectF()
    private val src = Rect()
    private var phase = 0f
    private val clipPath = android.graphics.Path()
    private val sweepMatrix = android.graphics.Matrix()
    private var sweep: SweepGradient? = null
    private var pressedScale = 1f

    var unread: Int = 0
        set(value) { if (field != value) { field = value; invalidate() } }

    var speaking: Boolean = false
        set(value) {
            if (field == value) return
            field = value
            if (value) animator.start() else { animator.cancel(); phase = 0f }
            invalidate()
        }

    var highlighted: Boolean = false
        set(value) { if (field != value) { field = value; pressedScale = if (value) 0.9f else 1f; invalidate() } }

    private val animator = ValueAnimator.ofFloat(0f, 1f).apply {
        duration = 1400
        repeatCount = ValueAnimator.INFINITE
        interpolator = LinearInterpolator()
        addUpdateListener { phase = it.animatedValue as Float; invalidate() }
    }

    init {
        contentDescription = "Mini bubble"
        // Crop the transparent margin so the face fills the circle nicely.
        src.set(0, 0, avatar.width, avatar.height)
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) = setMeasuredDimension(windowSize, windowSize)

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        val cx = w / 2f
        val cy = h / 2f
        val glowR = avatarSize / 2f + padding * 0.9f
        glowPaint.shader = RadialGradient(
            cx, cy, glowR,
            intArrayOf(0x669B6BFF, 0x332DD4BF, Color.TRANSPARENT), floatArrayOf(0.62f, 0.8f, 1f), Shader.TileMode.CLAMP,
        )
        sweep = SweepGradient(cx, cy, intArrayOf(PURPLE, TEAL, PURPLE), null)
        ringPaint.shader = sweep
    }

    override fun onDraw(canvas: Canvas) {
        val cx = width / 2f
        val cy = height / 2f
        val r = avatarSize / 2f * pressedScale

        // Soft purple/teal glow.
        val glowR = avatarSize / 2f + padding * 0.9f
        canvas.drawCircle(cx, cy, glowR, glowPaint)

        // Speaking: two expanding rings.
        if (speaking) {
            for (i in 0..1) {
                val p = (phase + i * 0.5f) % 1f
                pulsePaint.color = if (i == 0) TEAL else PURPLE
                pulsePaint.alpha = ((1f - p) * 220).toInt()
                canvas.drawCircle(cx, cy, r + p * (padding - context.dp(1f)), pulsePaint)
            }
        }

        // Avatar disc.
        canvas.drawCircle(cx, cy, r, bgPaint)
        canvas.save()
        clipPath.reset()
        clipPath.addCircle(cx, cy, r, android.graphics.Path.Direction.CW)
        canvas.clipPath(clipPath)
        val scale = (r * 2 * 0.98f) / maxOf(avatar.width, avatar.height).toFloat() * 1.12f
        val w = avatar.width * scale
        val h = avatar.height * scale
        clip.set(cx - w / 2, cy - h / 2 + r * 0.06f, cx + w / 2, cy + h / 2 + r * 0.06f)
        canvas.drawBitmap(avatar, src, clip, bitmapPaint)
        canvas.restore()

        // Gradient border (rotates while speaking).
        sweepMatrix.setRotate(if (speaking) phase * 360f else 0f, cx, cy)
        sweep?.setLocalMatrix(sweepMatrix)
        canvas.drawCircle(cx, cy, r - ringPaint.strokeWidth / 2, ringPaint)

        // Unread badge.
        if (unread > 0) {
            val label = if (unread > 99) "99+" else unread.toString()
            val br = context.dp(10f)
            val bw = maxOf(br * 2, badgeText.measureText(label) + context.dp(10f))
            val bx = cx + r * 0.72f
            val by = cy - r * 0.72f
            clip.set(bx - bw / 2, by - br, bx + bw / 2, by + br)
            canvas.drawRoundRect(clip, br, br, badgePaint)
            canvas.drawRoundRect(clip, br, br, badgeStroke)
            canvas.drawText(label, bx, by - (badgeText.descent() + badgeText.ascent()) / 2, badgeText)
        }
    }

    override fun onDetachedFromWindow() {
        animator.cancel()
        super.onDetachedFromWindow()
    }
}

/** Bottom-centre "× Dismiss" drop target. */
@SuppressLint("ViewConstructor")
class DismissView(context: Context) : View(context) {
    val zoneSize = context.dp(96f).toInt()
    val labelHeight = context.dp(22f).toInt()
    private val circle = Paint(Paint.ANTI_ALIAS_FLAG)
    private val stroke = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE; strokeWidth = context.dp(2f) }
    private val cross = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE; strokeWidth = context.dp(3f); strokeCap = Paint.Cap.ROUND
    }
    private val label = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE; textAlign = Paint.Align.CENTER; textSize = context.dp(13f); typeface = Typeface.DEFAULT_BOLD
        setShadowLayer(context.dp(3f), 0f, 0f, Color.BLACK)
    }

    var active: Boolean = false
        set(value) { if (field != value) { field = value; invalidate() } }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) =
        setMeasuredDimension(zoneSize, zoneSize + labelHeight)

    override fun onDraw(canvas: Canvas) {
        val cx = width / 2f
        val cy = zoneSize / 2f
        val r = zoneSize / 2f * (if (active) 0.92f else 0.7f)
        circle.color = if (active) 0xEEEF4444.toInt() else 0xCC1B1730.toInt()
        stroke.color = if (active) Color.WHITE else 0x99FFFFFF.toInt()
        canvas.drawCircle(cx, cy, r, circle)
        canvas.drawCircle(cx, cy, r, stroke)
        val c = r * 0.32f
        canvas.drawLine(cx - c, cy - c, cx + c, cy + c, cross)
        canvas.drawLine(cx - c, cy + c, cx + c, cy - c, cross)
        canvas.drawText("Dismiss", cx, zoneSize + labelHeight * 0.72f, label)
    }
}
