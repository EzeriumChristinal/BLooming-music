/*
 * Copyright (c) 2024 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.rust

import androidx.media3.exoplayer.source.ShuffleOrder
import androidx.media3.common.util.UnstableApi
import com.mardous.booming.playback.AppShuffleOrder
import com.mardous.booming.playback.ImprovedShuffleOrder
import com.mardous.booming.playback.ImprovedShuffleOrder.SerializedOrder

/**
 * [AppShuffleOrder] backed by the Rust shuffle engine (libbm_jni).
 *
 * Each instance owns a Rust handle; clone operations return new handles and
 * the handle is released when the order is garbage collected.
 */
@UnstableApi
class RustShuffleOrder internal constructor(internal val handle: Long) : AppShuffleOrder {

    override fun getLength(): Int = RustLib.shuffleLength(handle)

    override fun getNextIndex(index: Int): Int = RustLib.shuffleNext(handle, index)

    override fun getPreviousIndex(index: Int): Int = RustLib.shufflePrevious(handle, index)

    override fun getLastIndex(): Int = RustLib.shuffleLast(handle)

    override fun getFirstIndex(): Int = RustLib.shuffleFirst(handle)

    override fun cloneAndInsert(insertionIndex: Int, insertionCount: Int): ShuffleOrder =
        RustShuffleOrder(RustLib.shuffleInsert(handle, insertionIndex, insertionCount))

    override fun cloneAndRemove(indexFrom: Int, indexToExclusive: Int): ShuffleOrder =
        RustShuffleOrder(RustLib.shuffleRemove(handle, indexFrom, indexToExclusive))

    override fun cloneAndMove(
        indexFrom: Int,
        indexToExclusive: Int,
        newIndexFrom: Int,
    ): ShuffleOrder = RustShuffleOrder(
        RustLib.shuffleMove(handle, indexFrom, indexToExclusive, newIndexFrom)
    )

    override fun cloneAndClear(): ShuffleOrder = RustShuffleOrder(RustLib.shuffleClear(handle))

    override var playerIndex: Int
        get() = RustLib.shufflePlayerIndex(handle)
        set(value) = RustLib.shuffleSetPlayerIndex(handle, value)

    override fun toSerializedOrder(): SerializedOrder {
        val json = RustLib.shuffleToJson(handle) ?: return SerializedOrder(null, 0)
        return SerializedOrder.serializedFromJson(json)
    }

    @Suppress("Deprecation")
    protected fun finalize() {
        RustLib.shuffleClose(handle)
    }
}

/**
 * Create a shuffle order, using the Rust engine when [useRust] and the order
 * is non-empty; otherwise fall back to the Kotlin implementation. Empty orders
 * always use the Kotlin implementation (no Rust handle needed).
 */
@UnstableApi
fun createShuffleOrder(firstIndex: Int, length: Int, seed: Long, useRust: Boolean): ShuffleOrder =
    if (useRust && length > 0) {
        RustShuffleOrder(RustLib.shuffleCreate(length, firstIndex, seed))
    } else {
        ImprovedShuffleOrder(firstIndex, length, seed)
    }
