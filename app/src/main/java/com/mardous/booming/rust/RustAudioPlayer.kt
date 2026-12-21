/*
 * Copyright (c) 2024 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.rust

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

/**
 * Minimal audio player backed entirely by the Rust engine: symphonia decoding
 * to f32 PCM, ReplayGain applied in Rust, output through [AudioTrack].
 *
 * This is an opt-in playback path (the app's main playback still uses ExoPlayer
 * until this path is promoted). Supports play / pause / resume / stop; seeking
 * is not implemented yet.
 */
class RustAudioPlayer {
    private var decoderHandle = 0L
    private var audioTrack: AudioTrack? = null
    private var job: Job? = null
    private val scope = CoroutineScope(Dispatchers.IO)

    var onCompletion: (() -> Unit)? = null
    var onError: ((String) -> Unit)? = null

    val isPlaying: Boolean
        get() = audioTrack?.playState == AudioTrack.PLAYSTATE_PLAYING

    /** Start playing [path] from the beginning. */
    fun play(
        path: String,
        mode: Int = MODE_ALBUM,
        preAmp: Float = 0f,
        preAmpWithoutTag: Float = 0f,
    ) {
        stop()
        decoderHandle = RustLib.decodeOpen(path)
        if (decoderHandle == 0L) {
            onError?.invoke("Cannot decode $path")
            return
        }
        val spec = RustLib.decodeSpec(decoderHandle)
        if (spec == null || spec.size < 2) {
            RustLib.decodeClose(decoderHandle)
            decoderHandle = 0L
            onError?.invoke("Cannot read stream spec for $path")
            return
        }
        val sampleRate = spec[0]
        val channels = spec[1]
        val channelMask = if (channels == 1) {
            AudioFormat.CHANNEL_OUT_MONO
        } else {
            AudioFormat.CHANNEL_OUT_STEREO
        }
        val minBuffer = AudioTrack.getMinBufferSize(
            sampleRate,
            channelMask,
            AudioFormat.ENCODING_PCM_FLOAT,
        )
        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                    .setSampleRate(sampleRate)
                    .setChannelMask(channelMask)
                    .build()
            )
            .setBufferSizeInBytes(maxOf(minBuffer, 16384))
            .build()
        if (track.state != AudioTrack.STATE_INITIALIZED) {
            track.release()
            RustLib.decodeClose(decoderHandle)
            decoderHandle = 0L
            onError?.invoke("AudioTrack initialization failed")
            return
        }
        track.play()
        audioTrack = track
        val gainDb = RustLib.replayGainDbForSong(path, mode, preAmp, preAmpWithoutTag)
        startDecoding(track, gainDb)
    }

    fun pause() {
        job?.cancel()
        audioTrack?.pause()
    }

    fun resume() {
        val track = audioTrack ?: return
        if (decoderHandle == 0L) return
        track.play()
        startDecoding(track, currentGainDb)
    }

    fun stop() {
        job?.cancel()
        job = null
        audioTrack?.let {
            if (it.playState == AudioTrack.PLAYSTATE_PLAYING) it.stop()
            it.release()
        }
        audioTrack = null
        if (decoderHandle != 0L) {
            RustLib.decodeClose(decoderHandle)
            decoderHandle = 0L
        }
    }

    private var currentGainDb: Float = 0f

    private fun startDecoding(track: AudioTrack, gainDb: Float) {
        currentGainDb = gainDb
        job = scope.launch {
            try {
                while (isActive && decoderHandle != 0L) {
                    val samples = RustLib.decodeNext(decoderHandle) ?: break
                    val gained = RustLib.applyGainToFloatArray(samples, gainDb) ?: samples
                    val bytes = floatArrayToBytes(gained)
                    track.write(bytes, 0, bytes.size)
                }
                if (isActive) {
                    track.stop()
                    onCompletion?.invoke()
                }
            } catch (t: Throwable) {
                onError?.invoke(t.message ?: "Playback failed")
            } finally {
                if (decoderHandle != 0L) {
                    RustLib.decodeClose(decoderHandle)
                    decoderHandle = 0L
                }
            }
        }
    }

    private fun floatArrayToBytes(samples: FloatArray): ByteArray {
        val buffer = ByteBuffer.allocate(samples.size * 4).order(ByteOrder.nativeOrder())
        for (sample in samples) buffer.putFloat(sample)
        return buffer.array()
    }

    companion object {
        const val MODE_OFF = 0
        const val MODE_ALBUM = 1
        const val MODE_TRACK = 2
    }
}
