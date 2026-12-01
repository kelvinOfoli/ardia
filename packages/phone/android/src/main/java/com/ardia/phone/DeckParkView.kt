package com.ardia.phone

import android.content.Context
import android.view.View
import expo.modules.kotlin.AppContext
import expo.modules.kotlin.views.ExpoView

internal object ParkedAway {
    fun isAway(left: Float, top: Float, width: Int, height: Int, translationX: Float, translationY: Float, parentWidth: Int, parentHeight: Int): Boolean {
        if (parentWidth <= 0 || parentHeight <= 0 || width <= 0 || height <= 0) return false
        val x = left + translationX
        val y = top + translationY
        return x >= parentWidth || x + width <= 0f || y >= parentHeight || y + height <= 0f
    }
}

class DeckParkView(context: Context, appContext: AppContext) : ExpoView(context, appContext) {
    private var asked = View.VISIBLE

    override fun setTranslationX(translationX: Float) {
        super.setTranslationX(translationX)
        followPlace()
    }

    override fun setTranslationY(translationY: Float) {
        super.setTranslationY(translationY)
        followPlace()
    }

    override fun setVisibility(visibility: Int) {
        asked = visibility
        followPlace()
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) =
        setMeasuredDimension(MeasureSpec.getSize(widthMeasureSpec), MeasureSpec.getSize(heightMeasureSpec))

    override fun onLayout(changed: Boolean, left: Int, top: Int, right: Int, bottom: Int) = followPlace()

    private fun followPlace() {
        val host = parent as? View
        val away = host != null && ParkedAway.isAway(left.toFloat(), top.toFloat(), width, height, translationX, translationY, host.width, host.height)
        val next = if (away && asked == View.VISIBLE) View.INVISIBLE else asked
        if (visibility != next) super.setVisibility(next)
    }
}
