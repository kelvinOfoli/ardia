package com.ardia.phone

import android.app.Activity
import android.view.View
import android.widget.FrameLayout
import expo.modules.kotlin.AppContext
import java.time.Duration
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowSystemClock

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class DeckParkTest {
    private val renders = ArrayList<Runnable>()

    @Before
    fun deferred() {
        com.facebook.react.internal.featureflags.ReactNativeFeatureFlagsForTests.setUp()
        SceneWork.current = object : SceneWork {
            override fun render(job: Runnable) {
                renders += job
            }

            override fun toMain(job: Runnable) = job.run()
        }
    }

    @After
    fun background() {
        SceneWork.current = SceneWork.background
    }

    private class Scene(val holder: FrameLayout, val deck: DeckBackdropView)

    private fun scene(): Scene {
        val activity = Robolectric.buildActivity(Activity::class.java).setup().get()
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        val app = unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, AppContext::class.java) as AppContext
        val root = FrameLayout(activity)
        val holder = FrameLayout(activity)
        val deck = DeckBackdropView(activity, app).apply { color = "#B04A7A" }
        holder.addView(deck, FrameLayout.LayoutParams(1080, 2400))
        root.addView(holder, FrameLayout.LayoutParams(1080, 2400))
        activity.setContentView(root)
        root.measure(View.MeasureSpec.makeMeasureSpec(1080, View.MeasureSpec.EXACTLY), View.MeasureSpec.makeMeasureSpec(2400, View.MeasureSpec.EXACTLY))
        root.layout(0, 0, 1080, 2400)
        return Scene(holder, deck)
    }

    private fun onHardware(view: View) {
        val node = android.graphics.RenderNode("park-test")
        node.setPosition(0, 0, view.width.coerceAtLeast(1), view.height.coerceAtLeast(1))
        val canvas = node.beginRecording()
        try {
            view.draw(canvas)
        } finally {
            node.endRecording()
        }
    }

    private fun tick(deck: DeckBackdropView) {
        ShadowSystemClock.advanceBy(Duration.ofMillis(LookRules.FADE_FRAME_MILLIS))
        deck.advanceBlobs()
        while (renders.isNotEmpty()) renders.removeAt(0).run()
    }

    @Test
    fun `a deck parked off screen stops its blobs and asks for no scenes`() {
        val scene = scene()
        assertTrue("on screen the blobs move", scene.deck.isAnimating)
        scene.holder.translationX = 5000f
        val parksBefore = LookActivity.deckParks
        tick(scene.deck)
        assertFalse("off screen nothing moves", scene.deck.isAnimating)
        assertTrue(scene.deck.parkedOffScreen)
        assertEquals(parksBefore + 1, LookActivity.deckParks)
        renders.clear()
        tick(scene.deck)
        assertTrue("a parked deck renders no scene", renders.isEmpty())
    }

    @Test
    fun `a scene that finishes after the deck left the screen parks it, and its return redraws it`() {
        val scene = scene()
        tick(scene.deck)
        ShadowSystemClock.advanceBy(Duration.ofMillis(LookRules.FADE_FRAME_MILLIS))
        scene.deck.advanceBlobs()
        assertTrue("a visible tick asks the worker for a scene", renders.isNotEmpty())
        scene.holder.translationX = 5000f
        while (renders.isNotEmpty()) renders.removeAt(0).run()
        assertTrue("the finished scene finds the deck off screen and parks it", scene.deck.parkedOffScreen)
        onHardware(scene.deck)
        assertFalse("drawn while parked, nothing asks for another draw", scene.deck.isDirty)
        scene.holder.translationX = 0f
        scene.deck.viewTreeObserver.dispatchOnPreDraw()
        assertFalse(scene.deck.parkedOffScreen)
        assertTrue("back on screen it asks to be drawn, which restarts its ticks", scene.deck.isDirty)
    }

    @Test
    fun `a blend that was asked for before the deck parked doesn't clear the blend asked for after it woke`() {
        val scene = scene()
        repeat(4) { tick(scene.deck) }
        ShadowSystemClock.advanceBy(Duration.ofMillis(LookRules.FADE_FRAME_MILLIS))
        scene.deck.advanceBlobs()
        assertTrue("a visible tick has a blend in flight", scene.deck.blendPending)
        val before = renders.size
        scene.holder.translationX = 5000f
        ShadowSystemClock.advanceBy(Duration.ofMillis(LookRules.FADE_FRAME_MILLIS))
        scene.deck.advanceBlobs()
        assertTrue(scene.deck.parkedOffScreen)
        scene.holder.translationX = 0f
        scene.deck.viewTreeObserver.dispatchOnPreDraw()
        ShadowSystemClock.advanceBy(Duration.ofMillis(LookRules.FADE_FRAME_MILLIS))
        scene.deck.advanceBlobs()
        assertTrue("the woken deck asked for a new blend", scene.deck.blendPending)
        repeat(before) { renders.removeAt(0).run() }
        assertTrue("the stale blend's hand-back leaves the new blend in flight", scene.deck.blendPending)
    }

    @Test
    fun `a memory trim drops a parked deck's scenes as it does a hidden one's`() {
        val scene = scene()
        repeat(4) { tick(scene.deck) }
        assertTrue(scene.deck.holdsScene)
        scene.holder.translationX = 5000f
        tick(scene.deck)
        assertTrue(scene.deck.parkedOffScreen)
        LookMemory.trim()
        assertFalse("a parked deck keeps no scene through a trim", scene.deck.holdsScene)
    }

    @Test
    fun `a deck drawn while off screen paints nothing, warms its mesh off the main thread and paints once it shows`() {
        val scene = scene()
        scene.holder.translationX = 5000f
        val framesBefore = scene.deck.frames
        val parkedBefore = LookActivity.parkedDraws
        LookPaint.forgetCaches()
        renders.clear()
        onHardware(scene.deck)
        assertEquals("an off-screen draw paints no frame", framesBefore, scene.deck.frames)
        assertEquals(parkedBefore + 1, LookActivity.parkedDraws)
        assertTrue(scene.deck.parkedOffScreen)
        assertEquals("the mesh is warmed on the scene worker", 1, renders.size)
        onHardware(scene.deck)
        assertEquals("one warm-up at a time", 1, renders.size)
        renders.removeAt(0).run()
        scene.holder.translationX = 0f
        scene.deck.viewTreeObserver.dispatchOnPreDraw()
        assertTrue(scene.deck.isDirty)
        onHardware(scene.deck)
        assertEquals("on screen it paints again", framesBefore + 1, scene.deck.frames)
    }

    @Test
    fun `after the hidden app's release a parked deck's first draw paints nothing and warms the released mesh`() {
        val scene = scene()
        repeat(2) { tick(scene.deck) }
        scene.holder.translationX = 5000f
        tick(scene.deck)
        LookMemory.releaseAll()
        renders.clear()
        val framesBefore = scene.deck.frames
        onHardware(scene.deck)
        assertEquals("the resume's first draw rebuilds no paint for a deck off screen", framesBefore, scene.deck.frames)
        assertEquals("the mesh that the release dropped is warmed off the main thread", 1, renders.size)
        renders.removeAt(0).run()
        onHardware(scene.deck)
        assertTrue("a warmed mesh isn't warmed again", renders.isEmpty())
    }

    @Test
    fun `a warm-up that finishes after the hidden app's release leaves the cache empty`() {
        val scene = scene()
        scene.holder.translationX = 5000f
        tick(scene.deck)
        LookPaint.forgetCaches()
        renders.clear()
        onHardware(scene.deck)
        assertEquals(1, renders.size)
        LookMemory.releaseAll()
        renders.removeAt(0).run()
        val look = LookRules.look("#B04A7A", null, null)
        assertFalse("released while hidden, the cache stays released", LookPaint.hasMesh(look, false) || LookPaint.hasMesh(look, true))
    }

    @Test
    fun `the lab's count of moving decks leaves a parked deck out`() {
        val scene = scene()
        val moving = LookMemory.counts().animating
        scene.holder.translationX = 5000f
        tick(scene.deck)
        assertTrue(scene.deck.wantsMotion)
        assertTrue(scene.deck.parkedOffScreen)
        assertEquals(moving - 1, LookMemory.counts().animating)
    }

    @Test
    fun `the first traversal that brings a parked deck back starts it again`() {
        val scene = scene()
        scene.holder.translationX = 5000f
        tick(scene.deck)
        assertTrue(scene.deck.parkedOffScreen)
        scene.holder.translationX = 0f
        scene.deck.viewTreeObserver.dispatchOnPreDraw()
        assertFalse(scene.deck.parkedOffScreen)
        assertTrue(scene.deck.isAnimating)
    }
}
