/*
 * Copyright (c) 2026 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.playback.rust

import android.content.Context
import androidx.media3.common.MediaItem
import androidx.media3.datasource.DefaultDataSource
import androidx.media3.exoplayer.drm.DrmSessionManagerProvider
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.exoplayer.source.MediaSource
import androidx.media3.exoplayer.source.MediaSourceFactory
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.exoplayer.upstream.LoadErrorHandlingPolicy

/**
 * [MediaSourceFactory] decorator: file-backed songs (Rust index) are played
 * through [RustPcmExtractor] (symphonia decode) when the Rust audio player
 * preference is on; everything else delegates to the wrapped factory.
 */
class RustMediaSourceFactory(
    private val context: Context,
    private val delegate: DefaultMediaSourceFactory,
    private val isEnabled: () -> Boolean
) : MediaSourceFactory {

    override fun createMediaSource(mediaItem: MediaItem): MediaSource {
        val uri = mediaItem.localConfiguration?.uri
        if (isEnabled() && uri?.scheme == "file" && !uri.path.isNullOrEmpty()) {
            return ProgressiveMediaSource.Factory(
                DefaultDataSource.Factory(context),
                RustPcmExtractorsFactory(uri.path!!)
            ).createMediaSource(mediaItem)
        }
        return delegate.createMediaSource(mediaItem)
    }

    override fun getSupportedTypes(): IntArray = delegate.supportedTypes

    override fun setDrmSessionManagerProvider(
        drmSessionManagerProvider: DrmSessionManagerProvider
    ): MediaSourceFactory {
        delegate.setDrmSessionManagerProvider(drmSessionManagerProvider)
        return this
    }

    override fun setLoadErrorHandlingPolicy(
        loadErrorHandlingPolicy: LoadErrorHandlingPolicy
    ): MediaSourceFactory {
        delegate.setLoadErrorHandlingPolicy(loadErrorHandlingPolicy)
        return this
    }
}
