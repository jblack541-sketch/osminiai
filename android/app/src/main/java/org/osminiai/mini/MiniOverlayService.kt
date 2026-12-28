package org.osminiai.mini

import android.animation.ValueAnimator
import android.annotation.SuppressLint
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.graphics.PixelFormat
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.WindowManager
import android.view.animation.OvershootInterpolator
import android.widget.Toast
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlin.math.hypot

/** Foreground service that pins the floating Mini bubble and polls Team chat. */
class MiniOverlayService : Service() {

    private lateinit var wm: WindowManager
    private lateinit var store: PairingStore
    private var bubble: BubbleView? = null
    private var bubbleParams: WindowManager.LayoutParams? = null
    private var dismiss: DismissView? = null
    private var dismissParams: WindowManager.LayoutParams? = null
    private var snapAnimator: ValueAnimator? = null
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var pollJob: Job? = null
    private val tracker = MessageDiffTracker()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        wm = getSystemService(WindowManager::class.java)
        store = PairingStore(this)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Always promote to foreground first (required within a few seconds of start).
        try {
            ServiceCompat.startForeground(
                this, Notifications.OVERLAY_ID, Notifications.overlay(this),
                if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0,
            )
        } catch (e: Exception) {
            Log.w(TAG, "startForeground failed", e)
            stopSelf()
            return START_NOT_STICKY
        }
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (!Settings.canDrawOverlays(this)) {
            Toast.makeText(this, "Allow \"Display over other apps\" to pin Mini", Toast.LENGTH_LONG).show()
            stopSelf()
            return START_NOT_STICKY
        }
        if (bubble == null) showBubble()
        if (pollJob == null) startPolling()
        MiniState.overlayRunning.value = true
        return START_STICKY
    }

    override fun onDestroy() {
        MiniState.overlayRunning.value = false
        scope.cancel()
        snapAnimator?.cancel()
        removeDismissZone()
        bubble?.let { runCatching { wm.removeView(it) } }
        bubble = null
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        bubble?.post { snapToEdge(animate = false) }
    }

    // ---- Bubble -----------------------------------------------------------------------------

    private fun overlayType() = WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY

    @SuppressLint("ClickableViewAccessibility")
    private fun showBubble() {
        val view = BubbleView(this)
        val size = view.windowSize
        val (sw, sh) = screenSize()
        val params = WindowManager.LayoutParams(
            size, size, overlayType(),
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            x = if (store.bubbleOnRight) sw - size else 0
            y = store.bubbleY.takeIf { it >= 0 }?.coerceAtMost(sh - size) ?: (sh * 0.35f).toInt()
        }
        view.setOnTouchListener(DragListener(view, params))
        createDismissZone()
        wm.addView(view, params)
        bubble = view
        bubbleParams = params

        scope.launch { MiniState.unread.collect { view.unread = it } }
        scope.launch { MiniVoicePlayer.speaking.collect { view.speaking = it } }
    }

    private inner class DragListener(
        private val view: BubbleView,
        private val params: WindowManager.LayoutParams,
    ) : android.view.View.OnTouchListener {
        private val slop = 12f * resources.displayMetrics.density
        private var downX = 0f
        private var downY = 0f
        private var startX = 0
        private var startY = 0
        private var downTime = 0L
        private var dragging = false
        private var overDismiss = false

        override fun onTouch(v: android.view.View, e: MotionEvent): Boolean {
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    snapAnimator?.cancel()
                    downX = e.rawX; downY = e.rawY
                    startX = params.x; startY = params.y
                    downTime = SystemClock.uptimeMillis()
                    dragging = false
                    overDismiss = false
                    view.highlighted = true
                }
                MotionEvent.ACTION_MOVE -> {
                    val dx = e.rawX - downX
                    val dy = e.rawY - downY
                    if (!dragging && hypot(dx, dy) > slop) {
                        dragging = true
                        showDismissZone()
                    }
                    if (dragging) {
                        val (sw, sh) = screenSize()
                        params.x = (startX + dx).toInt().coerceIn(-view.windowSize / 3, sw - view.windowSize * 2 / 3)
                        params.y = (startY + dy).toInt().coerceIn(0, sh - view.windowSize)
                        val near = isOverDismiss(params, view.windowSize)
                        if (near != overDismiss) {
                            overDismiss = near
                            dismiss?.active = near
                            if (near) view.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                        }
                        if (near) magnetToDismiss(params, view.windowSize)
                        runCatching { wm.updateViewLayout(view, params) }
                    }
                }
                MotionEvent.ACTION_UP -> {
                    view.highlighted = false
                    val elapsed = SystemClock.uptimeMillis() - downTime
                    if (!dragging) {
                        if (elapsed < 300) { v.performClick(); onBubbleTap() }
                    } else if (overDismiss) {
                        hideDismissZone()
                        Toast.makeText(this@MiniOverlayService, "Mini unpinned", Toast.LENGTH_SHORT).show()
                        stopSelf()
                    } else {
                        hideDismissZone()
                        snapToEdge(animate = true)
                    }
                    dragging = false
                }
                MotionEvent.ACTION_CANCEL -> {
                    view.highlighted = false
                    hideDismissZone()
                    if (dragging) snapToEdge(animate = true)
                    dragging = false
                }
            }
            return true
        }
    }

    private fun onBubbleTap() {
        MiniState.clearUnread()
        Notifications.clearMessages(this)
        startActivity(
            Intent(this, MiniChatActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        )
    }

    private fun snapToEdge(animate: Boolean) {
        val view = bubble ?: return
        val params = bubbleParams ?: return
        val (sw, sh) = screenSize()
        val size = view.windowSize
        val toRight = params.x + size / 2 > sw / 2
        val targetX = if (toRight) sw - size else 0
        params.y = params.y.coerceIn(0, (sh - size).coerceAtLeast(0))
        store.bubbleOnRight = toRight
        store.bubbleY = params.y
        snapAnimator?.cancel()
        if (!animate) {
            params.x = targetX
            runCatching { wm.updateViewLayout(view, params) }
            return
        }
        snapAnimator = ValueAnimator.ofInt(params.x, targetX).apply {
            duration = 260
            interpolator = OvershootInterpolator(0.9f)
            addUpdateListener {
                params.x = it.animatedValue as Int
                if (view.isAttachedToWindow) runCatching { wm.updateViewLayout(view, params) }
            }
            start()
        }
    }

    // ---- Dismiss zone -----------------------------------------------------------------------

    /** Created hidden *before* the bubble so the bubble window always stays on top. */
    private fun createDismissZone() {
        val view = DismissView(this)
        val params = WindowManager.LayoutParams(
            view.zoneSize, view.zoneSize + view.labelHeight, overlayType(),
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            windowAnimations = android.R.style.Animation_Toast
        }
        view.visibility = android.view.View.GONE
        positionDismiss(view, params)
        runCatching { wm.addView(view, params) }
        dismiss = view
        dismissParams = params
    }

    private fun positionDismiss(view: DismissView, params: WindowManager.LayoutParams) {
        val (sw, sh) = screenSize()
        params.x = (sw - params.width) / 2
        params.y = sh - params.height - (72 * resources.displayMetrics.density).toInt()
        if (view.isAttachedToWindow) runCatching { wm.updateViewLayout(view, params) }
    }

    private var dismissShown = false

    private fun showDismissZone() {
        val view = dismiss ?: return
        val params = dismissParams ?: return
        positionDismiss(view, params)
        view.active = false
        view.visibility = android.view.View.VISIBLE
        dismissShown = true
    }

    private fun hideDismissZone() {
        dismiss?.let { it.active = false; it.visibility = android.view.View.GONE }
        dismissShown = false
    }

    private fun removeDismissZone() {
        dismiss?.let { runCatching { wm.removeView(it) } }
        dismiss = null
        dismissParams = null
        dismissShown = false
    }

    private fun dismissCenter(): Pair<Float, Float>? {
        if (!dismissShown) return null
        val d = dismiss ?: return null
        val p = dismissParams ?: return null
        return (p.x + d.zoneSize / 2f) to (p.y + d.zoneSize / 2f)
    }

    private fun isOverDismiss(params: WindowManager.LayoutParams, size: Int): Boolean {
        val (zx, zy) = dismissCenter() ?: return false
        val bx = params.x + size / 2f
        val by = params.y + size / 2f
        return hypot(bx - zx, by - zy) < (dismiss!!.zoneSize * 0.75f)
    }

    private fun magnetToDismiss(params: WindowManager.LayoutParams, size: Int) {
        val (zx, zy) = dismissCenter() ?: return
        params.x = (zx - size / 2f).toInt()
        params.y = (zy - size / 2f).toInt()
    }

    @Suppress("DEPRECATION")
    private fun screenSize(): Pair<Int, Int> {
        return if (Build.VERSION.SDK_INT >= 30) {
            val b = wm.currentWindowMetrics.bounds
            b.width() to b.height()
        } else {
            val m = android.util.DisplayMetrics()
            wm.defaultDisplay.getRealMetrics(m)
            m.widthPixels to m.heightPixels
        }
    }

    // ---- Polling ----------------------------------------------------------------------------

    private fun startPolling() {
        pollJob = scope.launch {
            while (isActive) {
                pollOnce()
                delay(POLL_MS)
            }
        }
    }

    private suspend fun pollOnce() {
        val config = store.load() ?: return
        try {
            val chat = TeamApi(config).withFallback(config, store) { api, _ -> api.fetchChat() }
            MiniState.latestChat.value = chat
            MiniState.connection.value = Connection.CONNECTED
            val fresh = tracker.update(chat.posts)
            if (fresh.isEmpty()) return
            MiniState.addUnread(fresh.size)
            // Never drop a needs-you item from notifications, even in a burst.
            val (urgent, routine) = fresh.partition { it.needsYou }
            (routine.takeLast(5) + urgent).forEach { Notifications.newPost(this, it) }
            if (store.autoRead) {
                MiniVoicePlayer.speak(PostFormat.batchSpeech(fresh, max = 3))
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            MiniState.connection.value = Connection.ERROR
            Log.i(TAG, "poll failed: ${e.message}")
        }
    }

    companion object {
        private const val TAG = "MiniOverlay"
        const val ACTION_STOP = "org.osminiai.mini.action.UNPIN"
        private const val POLL_MS = 10_000L

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, MiniOverlayService::class.java))
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, MiniOverlayService::class.java))
        }
    }
}
