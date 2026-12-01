package com.ardia.browser

import android.os.SystemClock
import androidx.webkit.JavaScriptReplyProxy

internal class PageMedia(
    private val pageId: String,
    private val isPrivate: Boolean,
    private val changed: (pageId: String, candidate: PageMediaRetention.Candidate?, payload: Map<String, Any?>) -> Unit,
) {
    private val frames = PageMediaFrames<JavaScriptReplyProxy>()
    private var sent: Pair<PageMediaReport, Double>? = null
    private var answeredUntil = Long.MIN_VALUE

    fun heard(data: String?, reply: JavaScriptReplyProxy): Boolean {
        if (data == null || !data.startsWith(PageMediaScript.PREFIX)) return false
        val message = PageMediaMessage.parse(data) ?: return true
        frames.heard(message, reply, SystemClock.uptimeMillis(), System.currentTimeMillis().toDouble())
        if (message is PageMediaMessage.Report) publish()
        return true
    }

    fun command(name: String, seconds: Double?): Boolean {
        val order = frames.order(name, seconds) ?: return false
        answeredUntil = SystemClock.uptimeMillis() + ANSWER_WINDOW_MS
        return runCatching { order.reply.postMessage(order.message) }.isSuccess
    }

    fun ended() {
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
        val candidate = frame?.let { PageMediaRetention.Candidate(pageId, it.report.state == PageMediaState.Playing, it.startedAt, it.pausedAt, it.report.hasVideo) }
        changed(pageId, candidate, payload(pageId, isPrivate, frame, System.currentTimeMillis().toDouble()))
    }

    companion object {
        const val EVENT = "pages.media"
        const val ANSWER_WINDOW_MS = 3_000L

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
