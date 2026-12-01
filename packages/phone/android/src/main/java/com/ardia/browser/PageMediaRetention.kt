package com.ardia.browser

object PageMediaRetention {
    data class Candidate(val id: String, val playing: Boolean, val startedAt: Long, val pausedAt: Long?, val hasVideo: Boolean = false)

    data class Kept(val firm: Set<String>, val whileMemoryAllows: Set<String>) {
        companion object {
            val NONE = Kept(emptySet(), emptySet())
        }
    }

    const val PAUSED_SLOTS = 2
    const val PAUSED_FOR_MS = 600_000L

    fun kept(candidates: Collection<Candidate>, now: Long): Kept {
        val firm = candidates.filter { it.playing }.map { it.id }.toSet()
        val paused = candidates
            .filter { !it.playing && now - (it.pausedAt ?: now) < PAUSED_FOR_MS }
            .sortedByDescending { it.pausedAt ?: 0L }
            .take(PAUSED_SLOTS)
            .map { it.id }
            .toSet()
        return Kept(firm, paused)
    }
}
