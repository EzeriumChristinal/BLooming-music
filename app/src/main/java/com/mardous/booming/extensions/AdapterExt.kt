/*
 * Copyright (c) 2024 Christians Martínez Alvarado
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

package com.mardous.booming.extensions

import androidx.cardview.widget.CardView
import androidx.lifecycle.findViewTreeLifecycleOwner
import androidx.lifecycle.lifecycleScope
import androidx.recyclerview.widget.RecyclerView
import coil3.load
import coil3.request.ImageRequest
import coil3.toBitmap
import com.google.android.material.card.MaterialCardView
import com.mardous.booming.coil.placeholderDrawableRes
import com.mardous.booming.core.model.PaletteColor
import com.mardous.booming.rust.RustLib
import com.mardous.booming.rust.toPaletteColor
import com.mardous.booming.data.model.Album
import com.mardous.booming.data.model.Artist
import com.mardous.booming.data.model.Genre
import com.mardous.booming.data.model.ReleaseYear
import com.mardous.booming.data.model.Song
import com.mardous.booming.extensions.resources.getPrimaryTextColor
import com.mardous.booming.extensions.resources.isColorLight
import com.mardous.booming.extensions.resources.toColorStateList
import com.mardous.booming.extensions.resources.withAlpha
import com.mardous.booming.ui.component.base.MediaEntryViewHolder
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.util.concurrent.ConcurrentHashMap

/**
 * Palette color cache keyed by image identity.
 *
 * Extracting palette colors (getPixels + Celebi quantization + Palette
 * generation) is CPU-heavy. Doing it on every `onBindViewHolder` while
 * scrolling a huge library queues frames and makes the UI feel unresponsive.
 * This cache stores the extracted `PaletteColor` per image so that:
 * - First bind of an image: load async, extract palette once, cache the color.
 * - Subsequent binds: apply the cached color synchronously — no extraction,
 *   no frame queue, instant placeholder-free color.
 */
private val paletteColorCache = ConcurrentHashMap<String, PaletteColor>()

/// Derive a stable cache key from the bind data so the same cover/artist
/// image reuses its cached palette instead of being re-extracted.
private fun paletteCacheKey(data: Any?): String? = when (data) {
    is Song -> "song|${data.albumId}|${data.rawDateModified}"
    is Album -> {
        val firstSong = data.safeGetFirstSong()
        "album|${data.id}|${firstSong.rawDateModified}"
    }
    is Artist -> "artist|${data.id}"
    is Genre -> "genre|${data.id}"
    is ReleaseYear -> "year|${data.year}"
    else -> null
}

private fun MediaEntryViewHolder.setColor(color: PaletteColor) {
    if (paletteColorContainer == null) return

    if (paletteColorContainer is CardView) {
        paletteColorContainer.setCardBackgroundColor(color.backgroundColor)
    } else {
        paletteColorContainer.setBackgroundColor(color.backgroundColor)
    }

    title?.setTextColor(color.primaryTextColor)
    text?.setTextColor(color.secondaryTextColor)
    imageText?.setTextColor(color.secondaryTextColor)
    menu?.iconTint = color.secondaryTextColor.toColorStateList()
    play?.backgroundTintList = color.primaryTextColor.withAlpha(0.85f).toColorStateList()
    play?.iconTint = getPrimaryTextColor(itemView.context, isDark = color.primaryTextColor.isColorLight)
        .toColorStateList()
}

fun MediaEntryViewHolder.loadPaletteImage(
    data: Any?,
    placeholderRes: Int,
    builder: ImageRequest.Builder.() -> Unit = {}
) {
    val cacheKey = paletteCacheKey(data)
    val cachedColor = cacheKey?.let { paletteColorCache[it] }

    // Apply cached color synchronously so scrolling never waits on palette
    // extraction for an image we've already processed.
    if (cachedColor != null) setColor(cachedColor)

    image?.load(data) {
        placeholderDrawableRes(itemView.context, placeholderRes)
        builder()
        listener(
            onError = { _, _ ->
                if (cachedColor == null) setColor(PaletteColor.errorColor(itemView.context))
            },
            onSuccess = { _, result ->
                // Only extract palette on a cache miss; cached colors were
                // already applied above. Extraction runs off the main thread
                // so it never blocks the UI frame.
                if (paletteColorContainer != null && cachedColor == null) {
                    itemView.findViewTreeLifecycleOwner()?.lifecycleScope?.launch {
                        val color = withContext(Dispatchers.Default) {
                            RustLib.paletteFor(result.image.toBitmap())
                                ?.toPaletteColor(itemView.context)
                                ?: PaletteColor.errorColor(itemView.context)
                        }
                        cacheKey?.let { paletteColorCache[it] = color }
                        if (isActive) setColor(color)
                    }
                }
            })
    }
}

var MediaEntryViewHolder.isActivated: Boolean
    get() = if (itemView is MaterialCardView) (itemView as MaterialCardView).isChecked else itemView.isActivated
    set(activated) {
        if (itemView is MaterialCardView) {
            (itemView as MaterialCardView).apply {
                isCheckable = true
                isChecked = activated
            }
        } else {
            itemView.isActivated = activated
        }
    }

val RecyclerView.Adapter<*>?.isNullOrEmpty: Boolean
    get() = this == null || isEmpty

val RecyclerView.Adapter<*>.isEmpty: Boolean
    get() = itemCount == 0