package com.ardia.phone

import android.app.Activity
import android.view.View
import android.view.View.MeasureSpec
import android.widget.FrameLayout
import expo.modules.kotlin.AppContext
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class DeckParkPlaceTest {
    private val activity: Activity = Robolectric.buildActivity(Activity::class.java).setup().get()

    private val appContext: AppContext = run {
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, AppContext::class.java) as AppContext
    }

    private fun exactly(size: Int) = MeasureSpec.makeMeasureSpec(size, MeasureSpec.EXACTLY)

    private fun fill(view: View) {
        view.measure(exactly(1080), exactly(2400))
        view.layout(0, 0, 1080, 2400)
    }

    private fun deckOnScreen(): DeckParkView {
        val deck = DeckParkView(activity, appContext)
        val host = FrameLayout(activity).apply { addView(deck) }
        activity.setContentView(host)
        fill(host)
        fill(deck)
        return deck
    }

    @Test
    fun aParkedDeckStaysHiddenWhenReactShowsItAfterALayout() {
        val deck = deckOnScreen()
        deck.translationX = 1080f
        assertEquals(View.INVISIBLE, deck.visibility)

        deck.visibility = View.VISIBLE
        assertEquals("Fabric sets VISIBLE after every layout of a view that isn't display none, which un-parked the deck", View.INVISIBLE, deck.visibility)

        deck.translationX = 0f
        assertEquals(View.VISIBLE, deck.visibility)
    }

    @Test
    fun aDeckReactHidStaysHiddenWhenItComesBackOnScreen() {
        val deck = deckOnScreen()
        deck.visibility = View.INVISIBLE
        deck.translationX = 1080f
        deck.translationX = 0f
        assertEquals("coming back on screen showed a deck React had hidden", View.INVISIBLE, deck.visibility)

        deck.visibility = View.VISIBLE
        assertEquals(View.VISIBLE, deck.visibility)
    }
}
