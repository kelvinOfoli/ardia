package com.ardia.phone

import android.app.Activity
import android.view.View
import android.widget.FrameLayout
import expo.modules.kotlin.AppContext
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
@GraphicsMode(GraphicsMode.Mode.NATIVE)
class SourcePlacementTest {
    private val activity: Activity = Robolectric.buildActivity(Activity::class.java).setup().get()

    private val appContext: AppContext = run {
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, AppContext::class.java) as AppContext
    }

    @Before
    fun flags() {
        com.facebook.react.internal.featureflags.ReactNativeFeatureFlagsForTests.setUp()
    }

    private class Scene(val shared: FrameLayout, val source: FrostSourceView, val glass: GlassView)

    private fun scene(): Scene {
        val root = FrameLayout(activity)
        activity.setContentView(root)
        val shared = FrameLayout(activity)
        root.addView(shared)
        val source = FrostSourceView(activity, appContext).apply { sourceId = "placement-test" }
        shared.addView(source)
        val glass = GlassView(activity, appContext).apply { this.source = "placement-test"; shape = "capsule" }
        shared.addView(glass)
        root.measure(View.MeasureSpec.makeMeasureSpec(400, View.MeasureSpec.EXACTLY), View.MeasureSpec.makeMeasureSpec(800, View.MeasureSpec.EXACTLY))
        root.layout(0, 0, 400, 800)
        shared.layout(0, 0, 400, 800)
        source.layout(0, 0, 400, 800)
        glass.layout(40, 700, 360, 760)
        return Scene(shared, source, glass)
    }

    @Test
    fun `a glass sits at its own place in its source`() {
        val scene = scene()
        val offset = scene.glass.offsetTo(scene.source)
        assertEquals(-40, (offset shr 32).toInt())
        assertEquals(-700, offset.toInt())
    }

    @Test
    fun `scaling what holds both the glass and its source leaves the glass where it is in the source`() {
        val scene = scene()
        val before = scene.glass.offsetTo(scene.source)
        scene.shared.pivotX = 200f
        scene.shared.pivotY = 400f
        scene.shared.scaleX = 0.94f
        scene.shared.scaleY = 0.94f
        assertEquals(before, scene.glass.offsetTo(scene.source))
    }

    @Test
    fun `moving the glass alone moves it in the source`() {
        val scene = scene()
        scene.glass.translationY = -24f
        val offset = scene.glass.offsetTo(scene.source)
        assertEquals(-40, (offset shr 32).toInt())
        assertEquals(-676, offset.toInt())
    }
}
