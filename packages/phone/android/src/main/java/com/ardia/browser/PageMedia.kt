package com.ardia.browser

import android.os.Handler
import android.os.SystemClock
import androidx.webkit.JavaScriptReplyProxy

internal class PageMedia(
    private val pageId: String,
    private val isPrivate: Boolean,
    private val handler: Handler,
    private val changed: (pageId: String, claim: PageMediaKeeper.Claim?, payload: Map<String, Any?>) -> Unit,
) {
    private val frames = PageMediaFrames<JavaScriptReplyProxy>()
    private val gate = PageMediaGate<JavaScriptReplyProxy>()
    private var sent: Pair<PageMediaReport, Double>? = null
    private var answeredUntil = Long.MIN_VALUE
    private val drain = Runnable { drainGate() }
    private val settle = Runnable { settleTransfer() }

    fun heard(data: String?, reply: JavaScriptReplyProxy): Boolean {
        if (data == null || !data.startsWith(PageMediaScript.PREFIX)) return false
        if (data.length > PageMediaMessage.LONGEST_MESSAGE + PageMediaScript.PREFIX.length) return true
        val now = SystemClock.uptimeMillis()
        if (gate.offer(reply, data, now)) take(listOf(reply to data), now)
        else gate.drainAt?.let { at -> handler.removeCallbacks(drain); handler.postAtTime(drain, at) }
        return true
    }

    private fun drainGate() {
        val now = SystemClock.uptimeMillis()
        val due = gate.drain(now)
        if (due.isNotEmpty()) take(due, now)
        gate.drainAt?.let { handler.postAtTime(drain, it) }
    }

    private fun take(messages: List<Pair<JavaScriptReplyProxy, String>>, now: Long) {
        val wall = System.currentTimeMillis().toDouble()
        for ((reply, data) in messages) PageMediaMessage.parse(data)?.let { frames.heard(it, reply, now, wall) }
        frames.nextSettle?.let { at -> handler.removeCallbacks(settle); handler.postAtTime(settle, at) }
        publish()
    }

    fun transferring() {
        frames.transferring(SystemClock.uptimeMillis() + TRANSFER_MS)
    }

    private fun settleTransfer() {
        if (frames.settle(SystemClock.uptimeMillis())) publish()
        else frames.nextSettle?.let { handler.postAtTime(settle, it) }
    }

    fun command(name: String, seconds: Double?): Boolean {
        val order = frames.order(name, seconds) ?: return false
        answeredUntil = SystemClock.uptimeMillis() + ANSWER_WINDOW_MS
        return runCatching { order.reply.postMessage(order.message) }.isSuccess
    }

    fun refresh(): Boolean {
        val order = frames.refreshOrder() ?: return false
        return runCatching { order.reply.postMessage(order.message) }.isSuccess
    }

    fun ended() {
        handler.removeCallbacks(drain)
        handler.removeCallbacks(settle)
        gate.clear()
        frames.clear()
        publish()
    }

    private fun publish() {
        val frame = frames.best()
        val next = frame?.let { it.report to it.startedWallMs }
        val answering = SystemClock.uptimeMillis() < answeredUntil
        if (next == null && sent == null) return
        if (next == sent && !answering) return
        sent = next
        val claim = frame?.let { PageMediaKeeper.Claim(it.report.state == PageMediaState.Playing, it.report.hasVideo, it.startedAt, it.pausedAt) }
        changed(pageId, claim, payload(pageId, isPrivate, frame, System.currentTimeMillis().toDouble()))
    }

    companion object {
        const val EVENT = "pages.media"
        const val ANSWER_WINDOW_MS = 3_000L
        const val TRANSFER_MS = 600L

        fun payload(pageId: String, isPrivate: Boolean, frame: PageMediaFrames.Frame<*>?, nowMs: Double): Map<String, Any?> {
            val report = frame?.report ?: return mapOf("name" to EVENT, "pageId" to pageId, "state" to PageMediaState.None.wire, "isPrivate" to isPrivate)
            return mapOf(
                "name" to EVENT,
                "pageId" to pageId,
                "state" to report.state.wire,
                "isPrivate" to isPrivate,
                "hasVideo" to report.hasVideo,
                "title" to report.title,
                "artist" to report.artist,
                "artworkUrl" to report.artworkUrl,
                "duration" to report.duration,
                "position" to report.position,
                "rate" to report.rate,
                "at" to nowMs,
                "startedAt" to frame.startedWallMs,
                "canPrevious" to report.canPrevious,
                "canNext" to report.canNext,
                "canPictureInPicture" to false,
                "inPictureInPicture" to false,
            )
        }
    }
}
