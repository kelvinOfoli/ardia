package com.ardia.browser

class PageMediaKeeper {
    data class Claim(val playing: Boolean, val hasVideo: Boolean, val startedAt: Long, val pausedAt: Long?)

    data class Kept(val firm: Set<String>, val whileMemoryAllows: Set<String>, val underPressure: Set<String>) {
        companion object {
            val NONE = Kept(emptySet(), emptySet(), emptySet())
        }
    }

    private class Heard(val claim: Claim, val at: Long, var askedAt: Long)

    private val claims = HashMap<String, Heard>()
    private val playAsked = HashMap<String, Long>()

    fun claim(id: String, claim: Claim?, now: Long) {
        if (claim == null) {
            claims.remove(id)
            return
        }
        claims[id] = Heard(claim, now, now)
        if (claim.playing) playAsked.remove(id)
    }

    fun forget(id: String) {
        claims.remove(id)
        playAsked.remove(id)
    }

    private fun fresh(heard: Heard, now: Long): Boolean = heard.claim.playing && now - heard.at < CLAIM_LIFETIME_MS

    fun kept(now: Long): Kept {
        val firm = claims.entries
            .filter { fresh(it.value, now) }
            .sortedByDescending { it.value.claim.startedAt }
            .take(MOST_PLAYING)
            .map { it.key }
        val paused = claims.entries
            .filter { !it.value.claim.playing && now - (it.value.claim.pausedAt ?: now) < PAUSED_FOR_MS }
            .sortedByDescending { it.value.claim.pausedAt ?: 0L }
            .take(PAUSED_SLOTS)
            .map { it.key }
        return Kept(firm.toSet(), paused.toSet(), firm.take(1).toSet())
    }

    fun parks(id: String, now: Long): Boolean {
        val heard = claims[id]
        if (heard != null && heard.claim.hasVideo && id in kept(now).firm) return true
        return (playAsked[id] ?: Long.MIN_VALUE) > now
    }

    fun playAsked(id: String, now: Long) {
        playAsked[id] = now + PLAY_CONFIRM_MS
    }

    fun playRefused(id: String) {
        playAsked.remove(id)
    }

    fun refreshDue(now: Long): List<String> {
        val firm = kept(now).firm
        return firm.filter { id -> claims[id]?.let { now - maxOf(it.at, it.askedAt) >= REFRESH_MS } == true }
    }

    fun refreshed(id: String, now: Long) {
        claims[id]?.askedAt = now
    }

    fun nextCheckAt(now: Long): Long? {
        val times = ArrayList<Long>()
        val kept = kept(now)
        for ((id, heard) in claims) {
            if (fresh(heard, now)) times += heard.at + CLAIM_LIFETIME_MS
            if (id in kept.firm) times += maxOf(heard.at, heard.askedAt) + REFRESH_MS
            val pausedAt = heard.claim.pausedAt
            if (id in kept.whileMemoryAllows && pausedAt != null) times += pausedAt + PAUSED_FOR_MS
        }
        for (until in playAsked.values) if (until > now) times += until
        return times.minOrNull()
    }

    companion object {
        const val MOST_PLAYING = 2
        const val PAUSED_SLOTS = 2
        const val PAUSED_FOR_MS = 600_000L
        const val CLAIM_LIFETIME_MS = 60_000L
        const val REFRESH_MS = 20_000L
        const val PLAY_CONFIRM_MS = 3_000L
    }
}
