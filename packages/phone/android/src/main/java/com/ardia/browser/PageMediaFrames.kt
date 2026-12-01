package com.ardia.browser

import org.json.JSONObject

class PageMediaFrames<R : Any> {
    class Frame<R>(
        val report: PageMediaReport,
        val reply: R,
        val updatedAt: Long,
        val startedAt: Long,
        val startedWallMs: Double,
        val pausedAt: Long?,
    )

    data class Order<R>(val reply: R, val message: String)

    private val frames = LinkedHashMap<String, Frame<R>>()
    private val known = LinkedHashMap<String, R>()

    val isEmpty: Boolean get() = frames.isEmpty()

    fun heard(message: PageMediaMessage, reply: R, now: Long, wallMs: Double) {
        when (message) {
            is PageMediaMessage.Hello -> remember(message.token, reply)
            is PageMediaMessage.Gone -> known.remove(message.token)
            is PageMediaMessage.Report -> take(message.report, reply, now, wallMs)
        }
    }

    private fun remember(token: String, reply: R) {
        known.remove(token)
        known[token] = reply
        while (known.size > KNOWN_FRAMES) known.remove(known.keys.first())
    }

    private fun take(report: PageMediaReport, reply: R, now: Long, wallMs: Double) {
        remember(report.token, reply)
        val previous = frames[report.token]
        if (report.state == PageMediaState.None) {
            frames.remove(report.token)
            return
        }
        val started = report.state == PageMediaState.Playing && (previous?.let { it.report.plays < report.plays } ?: true)
        val pausedAt = if (report.state == PageMediaState.Playing) null else (previous?.takeIf { it.report.state == report.state }?.pausedAt ?: now)
        frames[report.token] = Frame(
            report = report,
            reply = reply,
            updatedAt = now,
            startedAt = if (started) now else previous?.startedAt ?: now,
            startedWallMs = if (started) wallMs else previous?.startedWallMs ?: wallMs,
            pausedAt = pausedAt,
        )
        if (frames.size > REPORTING_FRAMES) frames.minByOrNull { it.value.updatedAt }?.key?.let(frames::remove)
    }

    fun best(): Frame<R>? = frames.values.maxWithOrNull(
        compareBy<Frame<R>> { it.report.state == PageMediaState.Playing }
            .thenBy { if (it.report.state == PageMediaState.Playing) it.startedAt else it.updatedAt },
    )

    fun order(command: String, seconds: Double?): Order<R>? {
        val frame = best() ?: return null
        val report = frame.report
        val accepted = when (command) {
            "play", "pause" -> true
            "skip" -> skipSeconds(seconds) != null
            "previous" -> report.canPrevious
            "next" -> report.canNext
            else -> false
        }
        if (!accepted) return null
        val body = JSONObject().put("token", report.token).put("name", command)
        if (command == "skip") body.put("seconds", skipSeconds(seconds))
        return Order(frame.reply, PageMediaScript.PREFIX + body)
    }

    fun clear() {
        frames.clear()
        known.clear()
    }

    companion object {
        const val REPORTING_FRAMES = 8
        const val KNOWN_FRAMES = 16
        val SKIP_CHOICES = listOf(10, 15, 30)

        fun skipSeconds(value: Double?): Int? {
            value ?: return null
            if (!value.isFinite()) return null
            val choice = SKIP_CHOICES.firstOrNull { it.toDouble() == kotlin.math.abs(value) } ?: return null
            return if (value < 0) -choice else choice
        }
    }
}
