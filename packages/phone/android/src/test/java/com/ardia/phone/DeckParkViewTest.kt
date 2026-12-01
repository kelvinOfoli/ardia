package com.ardia.phone

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DeckParkViewTest {
    private fun away(translationX: Float, translationY: Float = 0f) = ParkedAway.isAway(0f, 0f, 1080, 2400, translationX, translationY, 1080, 2400)

    @Test
    fun aDeckMovedWhollyOffItsParentIsAway() {
        assertTrue(away(100_000f))
        assertTrue(away(-100_000f))
        assertTrue(away(1080f))
        assertTrue(away(0f, 2400f))
    }

    @Test
    fun aDeckWithAnyPartOnItsParentIsShown() {
        assertFalse(away(0f))
        assertFalse(away(1079f))
        assertFalse(away(-1079f))
        assertFalse(away(0f, -2399f))
    }

    @Test
    fun aDeckNotLaidOutYetIsNeverHidden() {
        assertFalse(ParkedAway.isAway(0f, 0f, 0, 0, 100_000f, 0f, 1080, 2400))
        assertFalse(ParkedAway.isAway(0f, 0f, 1080, 2400, 100_000f, 0f, 0, 0))
    }
}
