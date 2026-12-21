/*
 * Copyright (c) 2026 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.playback.rust

import androidx.media3.common.C
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.ParsableByteArray
import androidx.media3.extractor.Extractor
import androidx.media3.extractor.ExtractorInput
import androidx.media3.extractor.ExtractorOutput
import androidx.media3.extractor.ExtractorsFactory
import androidx.media3.extractor.IndexSeekMap
import androidx.media3.extractor.PositionHolder
import androidx.media3.extractor.TrackOutput
import com.mardous.booming.rust.RustLib
import java.io.IOException

/**
 * Extractor that decodes an audio file with the Rust engine (symphonia) and
 * emits raw 16-bit PCM samples. ExoPlayer's platform raw decoder and audio
 * pipeline (AudioTrack, processors, position tracking) take over from there.
 *
 * Selected explicitly by [RustMediaSourceFactory] for file-backed songs when
 * the Rust audio player preference is on; [sniff] never matches.
 */
class RustPcmExtractor(private val path: String) : Extractor {

    private var decoderHandle = 0L
    private var trackOutput: TrackOutput? = null
    private var sampleRate = 0
    private var channels = 0
    private var positionUs = 0L
    private var eos = false
    private var durationUs = C.TIME_UNSET
    private val fileLength: Long by lazy { java.io.File(path).length() }

    /** Undelivered PCM bytes left after a chunk was only partially consumed. */
    private var pending = ByteArray(0)
    private var pendingOffset = 0

    override fun sniff(input: ExtractorInput): Boolean = false

    override fun init(output: ExtractorOutput) {
        openDecoder()
        val format = Format.Builder()
            .setId("rust-pcm")
            .setSampleMimeType(MimeTypes.AUDIO_RAW)
            .setSampleRate(sampleRate)
            .setChannelCount(channels)
            .setPcmEncoding(C.ENCODING_PCM_16BIT)
            .build()
        trackOutput = output.track(0, C.TRACK_TYPE_AUDIO)
        trackOutput?.format(format)
        val durationMs = RustLib.decodeDurationMs(decoderHandle)
        durationUs = if (durationMs > 0) durationMs * 1000L else C.TIME_UNSET
        trackOutput?.durationUs(durationUs)
        // A seek map is required for ExoPlayer to finish preparing the source.
        // Seeking is handled by the extractor itself (symphonia index seek with
        // a decode-forward fallback), so a single zero entry is sufficient.
        output.seekMap(IndexSeekMap(longArrayOf(0L), longArrayOf(0L), durationUs))
        output.endTracks()
    }

    override fun read(input: ExtractorInput, positionHolder: PositionHolder): Int {
        if (eos) return Extractor.RESULT_END_OF_INPUT
        val bytes = nextPcm() ?: run {
            eos = true
            return Extractor.RESULT_END_OF_INPUT
        }
        val timeUs = positionUs
        val sampleCount = bytes.size / 2
        positionUs += sampleCount.toLong() * 1_000_000L / (sampleRate * channels)
        trackOutput?.sampleData(ParsableByteArray(bytes), bytes.size)
        trackOutput?.sampleMetadata(timeUs, C.BUFFER_FLAG_KEY_FRAME, bytes.size, 0, null)
        advanceInput(input)
        return Extractor.RESULT_CONTINUE
    }

    /**
     * Advance the extractor input roughly in step with decoded audio. ExoPlayer
     * only applies backpressure when the input position grows, otherwise it
     * decodes the whole file up front. Skipping is cheap on file sources and
     * the Rust decoder reads through its own file handle.
     */
    private fun advanceInput(input: ExtractorInput) {
        if (durationUs <= 0 || fileLength <= 0) return
        val target = fileLength * positionUs / durationUs
        val current = input.getPosition()
        val remaining = (fileLength - current).coerceAtLeast(0)
        val toSkip = (target - current).coerceIn(0, remaining).coerceAtMost(Int.MAX_VALUE.toLong())
        if (toSkip <= 0) return
        try {
            input.skipFully(toSkip.toInt())
        } catch (_: IOException) {
            // Ignore: input may be exhausted at end of stream.
        }
    }

    override fun seek(position: Long, timeUs: Long) {
        // Fast path: ask symphonia to seek using the container index.
        val actualSeconds = RustLib.decodeSeek(decoderHandle, timeUs / 1_000_000.0)
        if (actualSeconds >= 0.0) {
            positionUs = (actualSeconds * 1_000_000).toLong()
            pending = ByteArray(0)
            pendingOffset = 0
            eos = false
            return
        }
        // Fallback: reopen and decode forward, dropping whole frames.
        openDecoder()
        positionUs = 0L
        eos = false
        pending = ByteArray(0)
        pendingOffset = 0
        // Frame-accurate fast-forward: drop whole frames until timeUs.
        while (positionUs < timeUs && !eos) {
            val chunk = nextPcm() ?: break
            val frameCount = chunk.size / 2
            val frameDurationUs = frameCount.toLong() * 1_000_000L / (sampleRate * channels)
            if (positionUs + frameDurationUs <= timeUs) {
                positionUs += frameDurationUs
            } else {
                val framesToSkip = ((timeUs - positionUs) * sampleRate * channels / 1_000_000L).toInt()
                    .coerceIn(0, frameCount)
                pending = chunk
                pendingOffset = framesToSkip * 2
                positionUs = timeUs
            }
        }
    }

    override fun release() {
        closeDecoder()
        trackOutput = null
    }

    private fun openDecoder() {
        closeDecoder()
        decoderHandle = RustLib.decodeOpen(path)
        if (decoderHandle == 0L) throw IOException("Cannot decode $path")
        val spec = RustLib.decodeSpec(decoderHandle)
        if (spec == null || spec.size < 2) {
            closeDecoder()
            throw IOException("Cannot read stream spec for $path")
        }
        sampleRate = spec[0]
        channels = spec[1]
    }

    private fun closeDecoder() {
        if (decoderHandle != 0L) {
            RustLib.decodeClose(decoderHandle)
            decoderHandle = 0L
        }
    }

    /** Next chunk of little-endian s16 PCM, honoring leftover partial chunks. */
    private fun nextPcm(): ByteArray? {
        if (pendingOffset < pending.size) {
            val result = pending.copyOfRange(pendingOffset, pending.size)
            pending = ByteArray(0)
            pendingOffset = 0
            return result
        }
        return RustLib.decodeNextPcm(decoderHandle)
    }
}

class RustPcmExtractorsFactory(private val path: String) : ExtractorsFactory {
    override fun createExtractors(): Array<Extractor> = arrayOf(RustPcmExtractor(path))
}
