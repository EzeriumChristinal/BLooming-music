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

/**
 * [AppShuffleOrder] backed by the Rust smart shuffle engine (libbm_jni).
 *
 * The initial permutation is computed entirely in Rust via [RustLib.smartShuffleBuild],
 * which applies Bayesian shrinkage, time-decayed playback history, favorite boost,
 * and hierarchical artist/genre statistics to produce a biased-but-explorative
 * ordering. The resulting permutation is then wrapped in a Kotlin
 * [ImprovedShuffleOrder] so all ExoPlayer shuffle contract operations
 * (next/previous navigation, insert, remove, move, clear) work correctly.
 *
 * This build-based variant does not create a persistent Rust handle.
 */
@UnstableApi
class RustSmartShuffleOrder internal constructor(
    internal val delegate: ImprovedShuffleOrder,
) : AppShuffleOrder {

    override fun getLength(): Int = delegate.length

    override fun getNextIndex(index: Int): Int = delegate.getNextIndex(index)

    override fun getPreviousIndex(index: Int): Int = delegate.getPreviousIndex(index)

    override fun getLastIndex(): Int = delegate.lastIndex

    override fun getFirstIndex(): Int = delegate.firstIndex

    override fun cloneAndInsert(insertionIndex: Int, insertionCount: Int): ShuffleOrder =
        RustSmartShuffleOrder(delegate.cloneAndInsert(insertionIndex, insertionCount) as ImprovedShuffleOrder)

    override fun cloneAndRemove(indexFrom: Int, indexToExclusive: Int): ShuffleOrder =
        RustSmartShuffleOrder(delegate.cloneAndRemove(indexFrom, indexToExclusive) as ImprovedShuffleOrder)

    override fun cloneAndMove(
        indexFrom: Int,
        indexToExclusive: Int,
        newIndexFrom: Int,
    ): ShuffleOrder = RustSmartShuffleOrder(
        delegate.cloneAndMove(indexFrom, indexToExclusive, newIndexFrom) as ImprovedShuffleOrder
    )

    override fun cloneAndClear(): ShuffleOrder =
        RustSmartShuffleOrder(delegate.cloneAndClear() as ImprovedShuffleOrder)

    override var playerIndex: Int
        get() = delegate.playerIndex
        set(value) { delegate.playerIndex = value }

    override fun toSerializedOrder(): ImprovedShuffleOrder.SerializedOrder =
        delegate.toSerializedOrder()
}

/// Create a smart shuffle order using the Rust engine.
///
/// All per-song stats are passed as parallel arrays. Returns a Rust-backed
/// shuffle order when the Rust library is enabled, or a Kotlin fallback.
@UnstableApi
fun createSmartShuffleOrder(
    songIds: LongArray,
    plays: LongArray,
    skips: LongArray,
    favorited: BooleanArray,
    lastPlayed: LongArray,
    artistIds: LongArray,
    genreIds: LongArray,
    durations: LongArray,
    seed: Long,
    useRust: Boolean,
): ShuffleOrder {
    if (!useRust || songIds.isEmpty()) {
        return ImprovedShuffleOrder(
            firstIndex = 0,
            length = songIds.size,
            randomSeed = seed,
        )
    }

    val order = RustLib.smartShuffleBuild(
        songIds = songIds,
        plays = plays,
        skips = skips,
        favorited = favorited,
        lastPlayed = lastPlayed,
        artistIds = artistIds,
        genreIds = genreIds,
        durations = durations,
    )

    return if (order != null && order.size == songIds.size) {
        RustSmartShuffleOrder(
            ImprovedShuffleOrder.fromShuffled(order, seed)
        )
    } else {
        ImprovedShuffleOrder(
            firstIndex = 0,
            length = songIds.size,
            randomSeed = seed,
        )
    }
}
