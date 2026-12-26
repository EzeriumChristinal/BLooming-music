/*
 * Copyright (c) 2024 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.rust

import android.content.Context
import android.graphics.Bitmap
import com.mardous.booming.core.model.PaletteColor
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Kotlin wrapper over the Rust engine ([libbm_jni](https://github.com/mardous/booming)).
 *
 * The Rust core owns the library index (SQLite), the filesystem scanner
 * (no MediaStore), tag parsing, cover extraction and symphonia-based PCM
 * decoding. All blocking calls must be made from a background thread —
 * the `suspend` helpers below do that for you.
 */
object RustLib {
    init {
        System.loadLibrary("bm_jni")
    }

    // Raw JNI surface

    external fun openDatabase(path: String): Int
    external fun closeDatabase()
    external fun scan(roots: Array<String>, force: Boolean): Int
    external fun songCount(): Long
    external fun querySongs(): String
    external fun queryAlbums(): String
    external fun queryArtists(): String
    external fun queryArtistsWithMinSongs(minCount: Long): String
    external fun queryArtistIdByName(name: String): Long
    external fun queryGenres(): String
    external fun queryYears(): String
    external fun searchSongs(query: String): String
    external fun songsByArtist(name: String): String
    external fun songsByGenre(name: String): String
    external fun songsByAlbum(albumId: Long): String
    external fun coverForSong(path: String, cacheDir: String): String?
    external fun decodeOpen(path: String): Long
    external fun decodeClose(handle: Long)
    external fun decodeSpec(handle: Long): IntArray?
    external fun decodeDurationMs(handle: Long): Long
    external fun decodeNext(handle: Long): FloatArray?
    external fun decodeNextPcm(handle: Long): ByteArray?
    external fun decodeNextPcmWithGain(handle: Long, gainDb: Float): ByteArray?
    external fun decodeSeek(handle: Long, seconds: Double): Double

    // Shuffle order engine. Handles are owned by Rust; call shuffleClose when
    // an order is no longer needed. clone* functions return new handles.
    external fun shuffleCreate(length: Int, firstIndex: Int, seed: Long): Long
    external fun shuffleCreateFromData(data: IntArray, seed: Long): Long
    external fun shuffleClose(handle: Long)
    external fun shuffleLength(handle: Long): Int
    external fun shuffleNext(handle: Long, index: Int): Int
    external fun shufflePrevious(handle: Long, index: Int): Int
    external fun shuffleFirst(handle: Long): Int
    external fun shuffleLast(handle: Long): Int
    external fun shufflePlayerIndex(handle: Long): Int
    external fun shuffleSetPlayerIndex(handle: Long, value: Int)
    external fun shuffleInsert(handle: Long, insertionIndex: Int, insertionCount: Int): Long
    external fun shuffleRemove(handle: Long, indexFrom: Int, indexToExclusive: Int): Long
    external fun shuffleMove(handle: Long, indexFrom: Int, indexToExclusive: Int, newIndexFrom: Int): Long
    external fun shuffleClear(handle: Long): Long
    external fun shuffleToJson(handle: Long): String?
    external fun replayGainForSong(path: String): String?
    external fun extractPalette(pixels: IntArray, width: Int, height: Int): String?
    external fun replayGainDbForSong(path: String, mode: Int, preAmp: Float, preAmpWithoutTag: Float): Float
    external fun applyGainToFloatArray(samples: FloatArray, gainDb: Float): FloatArray?
    external fun homeSuggestions(): String
    external fun songById(id: Long): String
    external fun songsByIds(ids: LongArray): String
    external fun songByPath(path: String): String

    // Smart shuffle: one-shot computation returning reordered indices.
    external fun smartShuffleBuild(
        songIds: LongArray,
        plays: LongArray,
        skips: LongArray,
        favorited: BooleanArray,
        lastPlayed: LongArray,
        artistIds: LongArray,
        genreIds: LongArray,
        durations: LongArray,
    ): IntArray?

    // Models

    data class RustSong(
        val id: Long,
        val path: String,
        val title: String,
        val track: Int,
        val disc: Int,
        val year: Int,
        val size: Long,
        val durationMs: Long,
        val dateAdded: Long,
        val dateModified: Long,
        val albumId: Long,
        val album: String,
        val albumArtist: String?,
        val artists: List<String>,
        val genres: List<String>,
        val ext: String,
        val hasCover: Boolean,
    )

    data class RustAlbum(
        val id: Long,
        val name: String,
        val artist: String,
        val year: Int,
        val songCount: Int,
        val hasCover: Boolean,
        val firstTrackPath: String,
    )

    data class RustArtist(
        val id: Long,
        val name: String,
        val songCount: Int,
        val albumCount: Int,
    )

    data class RustGenre(
        val id: Long,
        val name: String,
        val songCount: Int,
    )

    data class RustYear(
        val year: Int,
        val songCount: Int,
    )

    data class RustReplayGain(
        val trackGain: Float,
        val trackPeak: Float,
        val albumGain: Float,
        val albumPeak: Float,
    )

    data class RustPaletteColor(
        val background: Int,
        val primary: Int,
        val primaryText: Int,
        val secondaryText: Int,
    )

    // JSON parsing

    private fun parseSongs(json: String): List<RustSong> {
        val array = JSONArray(json)
        return List(array.length()) { i ->
            val o = array.getJSONObject(i)
            RustSong(
                id = o.optLong("id"),
                path = o.optString("path"),
                title = o.optString("title"),
                track = o.optInt("track"),
                disc = o.optInt("disc"),
                year = o.optInt("year"),
                size = o.optLong("size"),
                durationMs = o.optLong("durationMs"),
                dateAdded = o.optLong("dateAdded"),
                dateModified = o.optLong("dateModified"),
                albumId = o.optLong("albumId"),
                album = o.optString("album"),
                albumArtist = o.optString("albumArtist").takeIf { o.has("albumArtist") && !o.isNull("albumArtist") },
                artists = o.optJSONArray("artists").let { a ->
                    List(a?.length() ?: 0) { a.getString(it) }
                },
                genres = o.optJSONArray("genres").let { a ->
                    List(a?.length() ?: 0) { a.getString(it) }
                },
                ext = o.optString("ext"),
                hasCover = o.optBoolean("hasCover"),
            )
        }
    }

    private fun parseAlbums(json: String): List<RustAlbum> {
        val array = JSONArray(json)
        return List(array.length()) { i ->
            val o = array.getJSONObject(i)
            RustAlbum(
                id = o.optLong("id"),
                name = o.optString("name"),
                artist = o.optString("artist"),
                year = o.optInt("year"),
                songCount = o.optInt("songCount"),
                hasCover = o.optBoolean("hasCover"),
                firstTrackPath = o.optString("firstTrackPath"),
            )
        }
    }

    private fun parseArtists(json: String): List<RustArtist> {
        val array = JSONArray(json)
        return List(array.length()) { i ->
            val o = array.getJSONObject(i)
            RustArtist(
                id = o.optLong("id"),
                name = o.optString("name"),
                songCount = o.optInt("songCount"),
                albumCount = o.optInt("albumCount"),
            )
        }
    }

    private fun parseGenres(json: String): List<RustGenre> {
        val array = JSONArray(json)
        return List(array.length()) { i ->
            val o = array.getJSONObject(i)
            RustGenre(
                id = o.optLong("id"),
                name = o.optString("name"),
                songCount = o.optInt("songCount"),
            )
        }
    }

    private fun parseYears(json: String): List<RustYear> {
        val array = JSONArray(json)
        return List(array.length()) { i ->
            val o = array.getJSONObject(i)
            RustYear(
                year = o.optInt("year"),
                songCount = o.optInt("songCount"),
            )
        }
    }

    // Lifecycle

    /** Open the Rust library database inside the app's private storage. */
    fun openDatabase(context: Context): Boolean {
        val dbFile = File(context.filesDir, "booming-rust.db")
        return openDatabase(dbFile.absolutePath) == 0
    }

    /** Index the given music roots. Suspending; safe to call from any coroutine. */
    suspend fun scanLibrary(roots: List<String>, force: Boolean = false): Int =
        withContext(Dispatchers.IO) {
            scan(roots.toTypedArray(), force)
        }

    suspend fun allSongs(): List<RustSong> = withContext(Dispatchers.IO) { parseSongs(querySongs()) }
    suspend fun allAlbums(): List<RustAlbum> = withContext(Dispatchers.IO) { parseAlbums(queryAlbums()) }
    suspend fun allArtists(): List<RustArtist> = withContext(Dispatchers.IO) { parseArtists(queryArtists()) }
    suspend fun allArtistsWithMinSongs(minCount: Int): List<RustArtist> =
        withContext(Dispatchers.IO) { parseArtists(queryArtistsWithMinSongs(minCount.toLong())) }
    suspend fun artistIdByName(name: String): Long =
        withContext(Dispatchers.IO) { queryArtistIdByName(name) }
    suspend fun allGenres(): List<RustGenre> = withContext(Dispatchers.IO) { parseGenres(queryGenres()) }
    suspend fun allYearsRust(): List<RustYear> = withContext(Dispatchers.IO) { parseYears(queryYears()) }
    suspend fun search(query: String): List<RustSong> =
        withContext(Dispatchers.IO) { parseSongs(searchSongs(query)) }
    suspend fun getSongsByArtist(name: String): List<RustSong> =
        withContext(Dispatchers.IO) { parseSongs(songsByArtist(name)) }
    suspend fun getSongsByGenre(name: String): List<RustSong> =
        withContext(Dispatchers.IO) { parseSongs(songsByGenre(name)) }
    suspend fun getSongsByAlbum(albumId: Long): List<RustSong> =
        withContext(Dispatchers.IO) { parseSongs(songsByAlbum(albumId)) }
    suspend fun getSongById(id: Long): RustSong? =
        withContext(Dispatchers.IO) { parseSongs(songById(id)).firstOrNull() }
    suspend fun getSongsByIds(ids: List<Long>): List<RustSong> =
        withContext(Dispatchers.IO) { parseSongs(songsByIds(ids.toLongArray())) }
    suspend fun getSongByPath(path: String): RustSong? =
        withContext(Dispatchers.IO) { parseSongs(songByPath(path)).firstOrNull() }

    /** Resolve cover art for a track; returns a file path or null. */
    suspend fun coverFor(path: String, context: Context): String? =
        withContext(Dispatchers.IO) {
            coverForSong(path, File(context.cacheDir, "rust-covers").absolutePath)
        }

    /** Read ReplayGain tags for a track; null when the file cannot be read. */
    suspend fun replayGainFor(path: String): RustReplayGain? =
        withContext(Dispatchers.IO) {
            val json = replayGainForSong(path) ?: return@withContext null
            val o = JSONObject(json)
            RustReplayGain(
                trackGain = o.optDouble("trackGain").toFloat(),
                trackPeak = o.optDouble("trackPeak").toFloat(),
                albumGain = o.optDouble("albumGain").toFloat(),
                albumPeak = o.optDouble("albumPeak").toFloat(),
            )
        }

    /** Extract player palette colors from a bitmap (call from a background thread). */
    fun paletteFromBitmap(bitmap: Bitmap): RustPaletteColor? {
        if (bitmap.isRecycled || bitmap.width <= 0 || bitmap.height <= 0) return null
        val pixels = IntArray(bitmap.width * bitmap.height)
        bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        val json = extractPalette(pixels, bitmap.width, bitmap.height) ?: return null
        val o = JSONObject(json)
        return RustPaletteColor(
            background = o.optInt("background"),
            primary = o.optInt("primary"),
            primaryText = o.optInt("primaryText"),
            secondaryText = o.optInt("secondaryText"),
        )
    }

    suspend fun paletteFor(bitmap: Bitmap): RustPaletteColor? =
        withContext(Dispatchers.IO) { paletteFromBitmap(bitmap) }
}

/** Convert a Rust `0xRRGGBB` color to an Android ARGB color int. */
fun RustLib.RustPaletteColor.backgroundColor(): Int = background or 0xFF000000.toInt()
fun RustLib.RustPaletteColor.primaryColor(): Int = primary or 0xFF000000.toInt()
fun RustLib.RustPaletteColor.primaryTextColor(): Int = primaryText or 0xFF000000.toInt()
fun RustLib.RustPaletteColor.secondaryTextColor(): Int = secondaryText or 0xFF000000.toInt()

/** Convert a Rust palette result to the app's [PaletteColor] model. */
fun RustLib.RustPaletteColor.toPaletteColor(context: Context): PaletteColor =
    PaletteColor(
        backgroundColor = backgroundColor(),
        primaryColor = primaryColor(),
        primaryTextColor = primaryTextColor(),
        secondaryTextColor = secondaryTextColor(),
    )
