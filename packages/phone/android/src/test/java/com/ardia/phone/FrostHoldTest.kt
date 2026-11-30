package com.ardia.phone

import android.app.Activity
import android.view.View
import android.widget.FrameLayout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class FrostHoldTest {
    private val fill = 0xFF223344.toInt()

    @Test
    fun aHeldSourceDrawsItsFillUntilItsNamedCoverHidesAndNothingWithoutAFill() {
        assertNull(FrostHold.held(null, null))
        assertNull(FrostHold.held(null, true))
        assertEquals(fill, FrostHold.held(fill, null))
        assertEquals(fill, FrostHold.held(fill, true))
        assertNull(FrostHold.held(fill, false))
    }

    @Test
    fun aNamedCoverThatHasNotAppearedYetKeepsTheHoldForAWhileButOneThatHidOrNeverCameDoesNot() {
        assertTrue("shown", FrostHold.coverHolds(shown = true, seen = true, waitedMs = 5_000))
        assertTrue("not mounted yet", FrostHold.coverHolds(shown = false, seen = false, waitedMs = 90))
        assertFalse("seen, then hidden by the hand-over", FrostHold.coverHolds(shown = false, seen = true, waitedMs = 90))
        assertFalse("never came", FrostHold.coverHolds(shown = false, seen = false, waitedMs = FrostHold.COVER_WAIT_MS))
    }

    @Test
    fun aSourceStaysHeldFromTheMomentItsCoverIsNamedUntilThatCoverHasShownAndHidden() {
        val activity = Robolectric.buildActivity(Activity::class.java).setup().visible().get()
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        val app = unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, expo.modules.kotlin.AppContext::class.java) as expo.modules.kotlin.AppContext
        com.facebook.react.internal.featureflags.ReactNativeFeatureFlagsForTests.setUp()
        val root = FrameLayout(activity)
        activity.setContentView(root)
        val source = FrostSourceView(activity, app)
        root.addView(source)
        var clock = 1_000L
        source.now = { clock }
        val cover = View(activity)
        source.findCover = { name -> cover.takeIf { name == "cover" && it.isAttachedToWindow } }
        source.heldFill = fill
        assertEquals("held before any cover is named", fill, source.heldNow())
        source.heldUntil = "cover"
        clock += 90
        assertEquals("the named cover isn't mounted yet: still held", fill, source.heldNow())
        root.addView(cover, 100, 100)
        assertEquals("the cover shows: held", fill, source.heldNow())
        cover.visibility = View.INVISIBLE
        assertNull("the cover hid: released", source.heldNow())
        source.heldUntil = "other"
        clock += FrostHold.COVER_WAIT_MS
        assertNull("a cover that never comes releases after the wait", source.heldNow())
    }

    private class Held(val root: FrameLayout, val source: FrostSourceView, val glass: GlassView, val cover: View)

    private fun held(): Held {
        com.facebook.react.internal.featureflags.ReactNativeFeatureFlagsForTests.setUp()
        val activity = Robolectric.buildActivity(Activity::class.java).setup().visible().get()
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        val app = unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, expo.modules.kotlin.AppContext::class.java) as expo.modules.kotlin.AppContext
        val root = FrameLayout(activity)
        activity.setContentView(root)
        val source = FrostSourceView(activity, app).apply { sourceId = "hold-test" }
        root.addView(source, 200, 200)
        val glass = GlassView(activity, app).apply { this.source = "hold-test"; shape = "capsule" }
        root.addView(glass, 100, 40)
        val cover = View(activity)
        source.findCover = { name -> cover.takeIf { name == "cover" && it.isAttachedToWindow } }
        source.heldFill = fill
        return Held(root, source, glass, cover)
    }

    private fun drawn(view: View) {
        val node = android.graphics.RenderNode("hold-test")
        node.setPosition(0, 0, view.width.coerceAtLeast(1), view.height.coerceAtLeast(1))
        val canvas = node.beginRecording()
        try {
            view.draw(canvas)
        } finally {
            node.endRecording()
        }
    }

    @Test
    fun aCoverThatNeverMountsReleasesTheHoldAtTheDeadlineAndRedrawsTheGlassWithoutAFrame() {
        val scene = held()
        scene.source.heldUntil = "cover"
        assertEquals(fill, scene.source.heldNow())
        drawn(scene.glass)
        assertFalse(scene.glass.isDirty)
        org.robolectric.shadows.ShadowLooper.idleMainLooper(FrostHold.COVER_WAIT_MS, java.util.concurrent.TimeUnit.MILLISECONDS)
        assertNull("the wait ran out", scene.source.heldNow())
        assertTrue("and the glass was asked to draw live", scene.glass.isDirty)
    }

    @Test
    fun aSourceThatDetachesAndComesBackStillReleasesAtTheDeadline() {
        val scene = held()
        scene.source.heldUntil = "cover"
        org.robolectric.shadows.ShadowLooper.idleMainLooper(200, java.util.concurrent.TimeUnit.MILLISECONDS)
        scene.root.removeView(scene.source)
        scene.root.addView(scene.source, 0, android.widget.FrameLayout.LayoutParams(200, 200))
        drawn(scene.glass)
        assertFalse(scene.glass.isDirty)
        org.robolectric.shadows.ShadowLooper.idleMainLooper(FrostHold.COVER_WAIT_MS - 250, java.util.concurrent.TimeUnit.MILLISECONDS)
        assertEquals("just before the original deadline it is still held", fill, scene.source.heldNow())
        org.robolectric.shadows.ShadowLooper.idleMainLooper(50, java.util.concurrent.TimeUnit.MILLISECONDS)
        assertNull(scene.source.heldNow())
        assertTrue("the deadline survived the reattach", scene.glass.isDirty)
    }

    @Test
    fun aCoverNamedBeforeTheSourceAttachesStillReleasesAtTheDeadlineFromTheNaming() {
        val scene = held()
        scene.root.removeView(scene.source)
        scene.source.heldUntil = "cover"
        org.robolectric.shadows.ShadowLooper.idleMainLooper(300, java.util.concurrent.TimeUnit.MILLISECONDS)
        scene.root.addView(scene.source, 0, android.widget.FrameLayout.LayoutParams(200, 200))
        assertEquals(fill, scene.source.heldNow())
        drawn(scene.glass)
        org.robolectric.shadows.ShadowLooper.idleMainLooper(FrostHold.COVER_WAIT_MS - 300, java.util.concurrent.TimeUnit.MILLISECONDS)
        assertNull("500 ms after the naming, not after the attach", scene.source.heldNow())
        assertTrue(scene.glass.isDirty)
    }

    @Test
    fun aCoverFoundAlreadyHiddenReleasesTheHoldAtOnce() {
        val scene = held()
        scene.source.heldUntil = "cover"
        scene.cover.visibility = View.INVISIBLE
        scene.root.addView(scene.cover, 10, 10)
        assertNull("a mounted cover the hand-over already hid gets no grace", scene.source.heldNow())
    }

    @Test
    fun aCoverCountsAsShownOnlyWhileItIsAttachedAndVisible() {
        val activity = Robolectric.buildActivity(Activity::class.java).setup().visible().get()
        val cover = View(activity)
        assertFalse("no view", FrostHold.coverShown(null))
        assertFalse("not attached", FrostHold.coverShown(cover))
        activity.setContentView(FrameLayout(activity).apply { addView(cover, 100, 100) })
        assertTrue(FrostHold.coverShown(cover))
        cover.visibility = View.INVISIBLE
        assertFalse("the hand-over hid it", FrostHold.coverShown(cover))
    }
}
