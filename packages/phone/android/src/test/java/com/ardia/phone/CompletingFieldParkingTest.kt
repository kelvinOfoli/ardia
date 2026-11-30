package com.ardia.phone

import android.app.Activity
import android.os.Looper
import android.widget.EditText
import android.widget.FrameLayout
import com.facebook.react.bridge.BridgeReactContext
import com.facebook.react.bridge.NativeModule
import com.facebook.react.uimanager.ThemedReactContext
import expo.modules.kotlin.AppContext
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.Robolectric
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class CompletingFieldParkingTest {
    private val activity: Activity = Robolectric.buildActivity(Activity::class.java).setup().get()

    private val appContext: AppContext = run {
        val unsafe = Class.forName("sun.misc.Unsafe").getDeclaredField("theUnsafe").apply { isAccessible = true }.get(null)
        unsafe.javaClass.getMethod("allocateInstance", Class::class.java).invoke(unsafe, AppContext::class.java) as AppContext
    }

    private val other = EditText(activity)

    @Suppress("DEPRECATION")
    private val noModules = object : BridgeReactContext(activity) {
        override fun isBridgeless(): Boolean = true

        override fun getNativeModules(): Collection<NativeModule> = emptyList()
    }

    private val reactContext = ThemedReactContext(noModules, activity, null, -1)

    private val view = CompletingFieldView(reactContext, appContext)

    init {
        activity.setContentView(FrameLayout(activity).apply {
            addView(other)
            addView(view)
        })
        other.requestFocus()
    }

    private fun update(parked: Boolean, reveal: Int) {
        view.parkedProp = parked
        view.revealFocusProp = reveal
        view.propsUpdated()
        shadowOf(Looper.getMainLooper()).idle()
    }

    private val editorAttached: Boolean get() = view.childCount == 1 && view.getChildAt(0).isAttachedToWindow

    @Test
    fun aParkedFieldHoldsNoEditorOnTheWindowUntilItsRevealAndParksAgainWhenTheRevealIsWithdrawn() {
        assertEquals(true, editorAttached)
        update(parked = true, reveal = 0)
        assertEquals(false, editorAttached)
        update(parked = true, reveal = 1)
        assertEquals(true, editorAttached)
        update(parked = true, reveal = 0)
        assertEquals(false, editorAttached)
        update(parked = false, reveal = 0)
        assertEquals(true, editorAttached)
    }

    @Test
    fun aFocusCallAttachesAParkedFieldAndLosingFocusParksItAgain() {
        update(parked = true, reveal = 0)
        assertEquals(false, editorAttached)
        view.focusField()
        assertEquals(true, editorAttached)
        other.requestFocus()
        shadowOf(Looper.getMainLooper()).idle()
        assertEquals(false, editorAttached)
    }
}
