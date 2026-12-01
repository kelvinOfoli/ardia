package com.ardia.phone

import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HostVisibilityTest {
    private class Host : LifecycleOwner {
        val registry = LifecycleRegistry.createUnsafe(this)
        override val lifecycle: Lifecycle get() = registry

        fun reach(vararg events: Lifecycle.Event) {
            for (event in events) registry.handleLifecycleEvent(event)
        }
    }

    private val seen = mutableListOf<String>()
    private val visibility = HostVisibility(shown = { seen += "shown" }, hidden = { seen += "hidden" })

    private fun onScreen() = Host().apply { reach(Lifecycle.Event.ON_CREATE, Lifecycle.Event.ON_START, Lifecycle.Event.ON_RESUME) }

    @Test
    fun aPauseAloneNeverHidesTheHost() {
        val host = onScreen()
        visibility.watch(host)
        assertEquals(listOf("shown"), seen)

        host.reach(Lifecycle.Event.ON_PAUSE)
        assertEquals("a permission prompt or a share sheet pauses the host and leaves it on screen", listOf("shown"), seen)
        assertFalse(visibility.hostIsOffScreen)

        host.reach(Lifecycle.Event.ON_RESUME, Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP)
        assertEquals(listOf("shown", "hidden"), seen)
        assertTrue(visibility.hostIsOffScreen)

        host.reach(Lifecycle.Event.ON_START)
        assertEquals(listOf("shown", "hidden", "shown"), seen)
    }

    @Test
    fun watchingTheSameHostAgainReportsNothingNew() {
        val host = onScreen()
        visibility.watch(host)
        visibility.watch(host)
        assertEquals(listOf("shown"), seen)
    }

    @Test
    fun aHostThatStoppedBeforeItWasWatchedIsReportedHidden() {
        val host = onScreen()
        host.reach(Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP)
        visibility.watch(host)
        assertEquals("an attach that runs after the app left must not leave its pages running", listOf("hidden"), seen)
        assertTrue(visibility.hostIsOffScreen)

        host.reach(Lifecycle.Event.ON_START)
        assertEquals(listOf("hidden", "shown"), seen)
    }

    @Test
    fun withNoHostNothingIsOffScreen() {
        assertFalse(visibility.hostIsOffScreen)
        val host = onScreen()
        visibility.watch(host)
        host.reach(Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP)
        visibility.watch(null)
        assertFalse(visibility.hostIsOffScreen)
    }

    @Test
    fun aReplacedHostNoLongerReports() {
        val old = onScreen()
        visibility.watch(old)
        val next = Host()
        next.reach(Lifecycle.Event.ON_CREATE)
        visibility.watch(next)
        assertEquals(listOf("shown", "hidden"), seen)
        seen.clear()

        old.reach(Lifecycle.Event.ON_PAUSE, Lifecycle.Event.ON_STOP, Lifecycle.Event.ON_DESTROY)
        assertEquals(emptyList<String>(), seen)

        next.reach(Lifecycle.Event.ON_START)
        assertEquals(listOf("shown"), seen)

        visibility.watch(null)
        next.reach(Lifecycle.Event.ON_STOP)
        assertEquals(listOf("shown"), seen)
    }
}
