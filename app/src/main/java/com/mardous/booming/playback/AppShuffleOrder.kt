/*
 * Copyright (c) 2024 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.playback

import androidx.media3.exoplayer.source.ShuffleOrder
import androidx.media3.common.util.UnstableApi
import com.mardous.booming.playback.ImprovedShuffleOrder.SerializedOrder

/**
 * Common contract for the app's shuffle orders, implemented by both the
 * Kotlin [ImprovedShuffleOrder] and the Rust-backed
 * `com.mardous.booming.rust.RustShuffleOrder`.
 */
@UnstableApi
interface AppShuffleOrder : ShuffleOrder {
    var playerIndex: Int

    /** Serialize to the shared persisted format (same JSON as the Kotlin order). */
    fun toSerializedOrder(): SerializedOrder
}
