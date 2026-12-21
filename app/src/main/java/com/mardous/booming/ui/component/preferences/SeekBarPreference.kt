/*
 * Copyright (c) 2025 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <http://www.gnu.org/licenses/>.
 */

package com.mardous.booming.ui.component.preferences

import android.content.Context
import android.util.AttributeSet
import android.view.View
import android.widget.SeekBar
import android.widget.TextView
import androidx.preference.Preference
import androidx.preference.PreferenceViewHolder
import com.mardous.booming.R
import kotlin.math.roundToInt

/**
 * A [Preference] that displays a [SeekBar] for selecting a float value within a range.
 *
 * The value is stored as a string in SharedPreferences and parsed as a float.
 * The seek bar maps the float range [min, max] to integer progress [0, maxSteps].
 */
class SeekBarPreference @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
    defStyleAttr: Int = androidx.preference.R.attr.preferenceStyle
) : Preference(context, attrs, defStyleAttr), SeekBar.OnSeekBarChangeListener {

    private var seekBar: SeekBar? = null
    private var valueText: TextView? = null
    private var minValue: Float = 0.5f
    private var maxValue: Float = 3.0f
    private var stepSize: Float = 0.05f
    private var isUpdating = false

    /** Current float value. */
    var value: Float
        get() {
            val raw = preferenceManager?.sharedPreferences?.getString(key, "") ?: ""
            return raw.toFloatOrNull() ?: minValue
        }
        set(v) {
            val clamped = v.coerceIn(minValue, maxValue)
            preferenceManager?.sharedPreferences?.edit()?.putString(key, clamped.toString())?.apply()
            notifyChanged()
        }

    private val maxSteps: Int
        get() = ((maxValue - minValue) / stepSize).roundToInt()

    override fun onBindViewHolder(holder: PreferenceViewHolder) {
        super.onBindViewHolder(holder)
        holder.itemView.background = null

        seekBar = holder.findViewById(R.id.seekbar) as? SeekBar
        valueText = holder.findViewById(R.id.seekbar_value) as? TextView

        seekBar?.let { sb ->
            sb.max = maxSteps
            sb.isClickable = true
            sb.isFocusable = true
            sb.setOnSeekBarChangeListener(this)

            val currentValue = value
            val progress = ((currentValue - minValue) / stepSize).roundToInt()
            sb.progress = progress.coerceIn(0, maxSteps)
            updateValueText(currentValue)
        }
    }

    override fun onPrepareForRemoval() {
        super.onPrepareForRemoval()
        seekBar?.setOnSeekBarChangeListener(null)
        seekBar = null
        valueText = null
    }

    override fun onProgressChanged(seekBar: SeekBar, progress: Int, fromUser: Boolean) {
        if (isUpdating) return
        val newValue = minValue + progress * stepSize
        updateValueText(newValue)
        if (fromUser) {
            value = newValue
        }
    }

    override fun onStartTrackingTouch(seekBar: SeekBar) {}

    override fun onStopTrackingTouch(seekBar: SeekBar) {}

    private fun updateValueText(floatValue: Float) {
        val percent = (floatValue * 100).roundToInt()
        valueText?.text = context.getString(R.string.ui_scale_percent, percent)
    }
}
