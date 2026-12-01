package com.ardia.browser

class PageMediaGate<R : Any>(private val intervalMs: Long = INTERVAL_MS, private val senders: Int = PageMediaFrames.KNOWN_FRAMES) {
    private val waiting = LinkedHashMap<R, String>()
    private var lastPass = Long.MIN_VALUE / 2

    val drainAt: Long? get() = if (waiting.isEmpty()) null else lastPass + intervalMs

    fun offer(sender: R, data: String, now: Long): Boolean {
        if (waiting.isEmpty() && now - lastPass >= intervalMs) {
            lastPass = now
            return true
        }
        if (sender !in waiting && waiting.size >= senders) return false
        waiting.remove(sender)
        waiting[sender] = data
        return false
    }

    fun drain(now: Long): List<Pair<R, String>> {
        if (waiting.isEmpty() || now < lastPass + intervalMs) return emptyList()
        lastPass = now
        val due = waiting.toList()
        waiting.clear()
        return due
    }

    fun clear() {
        waiting.clear()
    }

    companion object {
        const val INTERVAL_MS = 100L
    }
}
