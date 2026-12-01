package com.ardia.browser

interface DiscardablePage {
    val isLive: Boolean

    fun makeLive()

    fun discard()
}

class LivePageRoster<P : DiscardablePage>(limit: Int, private val kept: () -> PageMediaKeeper.Kept = { PageMediaKeeper.Kept.NONE }) {
    val limit: Int = maxOf(1, limit)
    private val recency = ArrayList<String>()
    private val pages = LinkedHashMap<String, P>()

    val liveIds: List<String> get() = recency.filter { pages[it]?.isLive == true }

    val mostRecent: String? get() = recency.lastOrNull()

    val allPages: Collection<P> get() = pages.values

    fun page(id: String): P? = pages[id]

    fun register(page: P, id: String) {
        pages[id] = page
    }

    fun activate(id: String) {
        val page = pages[id] ?: return
        recency.remove(id)
        recency.add(id)
        if (!page.isLive) page.makeLive()
        trim(keeping = id)
    }

    fun remove(id: String): P? {
        recency.remove(id)
        val page = pages.remove(id) ?: return null
        if (page.isLive) page.discard()
        return page
    }

    fun retrim() {
        recency.lastOrNull()?.let(::trim)
    }

    fun discardAll(except: String?) {
        val firm = kept().underPressure
        for (id in recency) {
            if (id == except || id in firm) continue
            val page = pages[id] ?: continue
            if (page.isLive) page.discard()
        }
        recency.retainAll { it != except && it in firm && pages[it]?.isLive == true }
        if (except != null && pages[except]?.isLive == true) recency.add(except)
    }

    private fun trim(keeping: String) {
        val live = liveIds.toMutableList()
        val held = kept().let { it.firm + it.whileMemoryAllows }
        while (live.size > limit) {
            val oldest = live.firstOrNull { it != keeping && it !in held } ?: break
            pages[oldest]?.discard()
            recency.remove(oldest)
            live.remove(oldest)
        }
    }
}
