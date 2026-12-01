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

    private class Held(val report: PageMediaReport, val at: Long, val wallMs: Double)

    private val frames = LinkedHashMap<R, Frame<R>>()
    private val known = LinkedHashMap<R, String>()
    private val held = LinkedHashMap<R, Held>()
    private var transferUntil = Long.MIN_VALUE

    val reporting: Int get() = frames.size

    val nextSettle: Long? get() = if (held.isEmpty()) null else transferUntil

    fun transferring(until: Long) {
        transferUntil = maxOf(transferUntil, until)
    }

    fun heard(message: PageMediaMessage, owner: R, now: Long, wallMs: Double) {
        if (known.any { it.key != owner && it.value == message.token }) return
        when (message) {
            is PageMediaMessage.Hello -> remember(owner, message.token)
            is PageMediaMessage.Gone -> if (known[owner] == message.token) forget(owner)
            is PageMediaMessage.Report -> {
                remember(owner, message.report.token)
                take(owner, message.report, now, wallMs)
            }
        }
    }

    fun settle(now: Long): Boolean {
        if (held.isEmpty() || now < transferUntil) return false
        val due = held.toList()
        held.clear()
        for ((owner, pause) in due) store(owner, pause.report, pause.at, pause.wallMs)
        return true
    }

    private fun remember(owner: R, token: String) {
        if (known[owner] != token) {
            frames.remove(owner)
            held.remove(owner)
        }
        known.remove(owner)
        known[owner] = token
        while (known.size > KNOWN_FRAMES) forget(known.keys.first())
    }

    private fun forget(owner: R) {
        known.remove(owner)
        frames.remove(owner)
        held.remove(owner)
    }

    private fun take(owner: R, report: PageMediaReport, now: Long, wallMs: Double) {
        val previous = frames[owner]
        if (report.state == PageMediaState.None) {
            frames.remove(owner)
            held.remove(owner)
            return
        }
        if (now < transferUntil && report.state == PageMediaState.Paused && previous?.report?.state == PageMediaState.Playing) {
            held[owner] = Held(report, now, wallMs)
            return
        }
        store(owner, report, now, wallMs)
    }

    private fun store(owner: R, report: PageMediaReport, now: Long, wallMs: Double) {
        val previous = frames[owner]
        val resumed = held.remove(owner) != null && report.state == PageMediaState.Playing && previous?.report?.state == PageMediaState.Playing
        val started = report.state == PageMediaState.Playing && !resumed && (previous?.let { it.report.plays < report.plays } ?: true)
        val pausedAt = if (report.state == PageMediaState.Playing) null else (previous?.takeIf { it.report.state == report.state }?.pausedAt ?: now)
        frames.remove(owner)
        frames[owner] = Frame(
            report = report,
            reply = owner,
            updatedAt = now,
            startedAt = if (started) now else previous?.startedAt ?: now,
            startedWallMs = if (started) wallMs else previous?.startedWallMs ?: wallMs,
            pausedAt = pausedAt,
        )
        while (frames.size > REPORTING_FRAMES) {
            val idle = frames.entries.firstOrNull { it.key != owner && it.value.report.state != PageMediaState.Playing } ?: frames.entries.first { it.key != owner }
            frames.remove(idle.key)
        }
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
        return build(frame, command, if (command == "skip") skipSeconds(seconds) else null)
    }

    fun refreshOrder(): Order<R>? = best()?.let { build(it, REFRESH_COMMAND, null) }

    private fun build(frame: Frame<R>, command: String, seconds: Int?): Order<R> {
        val body = JSONObject().put("token", frame.report.token).put("name", command)
        if (seconds != null) body.put("seconds", seconds)
        return Order(frame.reply, PageMediaScript.PREFIX + body)
    }

    fun clear() {
        frames.clear()
        known.clear()
        held.clear()
        transferUntil = Long.MIN_VALUE
    }

    companion object {
        const val REPORTING_FRAMES = 8
        const val KNOWN_FRAMES = 16
        const val REFRESH_COMMAND = "report"
        val SKIP_CHOICES = listOf(10, 15, 30)

        fun skipSeconds(value: Double?): Int? {
            value ?: return null
            if (!value.isFinite()) return null
            val choice = SKIP_CHOICES.firstOrNull { it.toDouble() == kotlin.math.abs(value) } ?: return null
            return if (value < 0) -choice else choice
        }
    }
}
