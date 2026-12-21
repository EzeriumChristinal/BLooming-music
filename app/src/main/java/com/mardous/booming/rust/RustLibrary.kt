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
import android.os.Environment
import androidx.preference.PreferenceManager
import com.mardous.booming.core.sort.AlbumSortMode
import com.mardous.booming.core.sort.ArtistSortMode
import com.mardous.booming.data.model.Album
import com.mardous.booming.data.model.Artist
import com.mardous.booming.data.model.Genre
import com.mardous.booming.data.model.Song
import com.mardous.booming.util.Preferences
import com.mardous.booming.util.RUST_LIBRARY_ENABLED
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import java.io.File

/**
 * Manages the Rust library engine ([RustLib]): database lifecycle, filesystem
 * scanning (no MediaStore) and mapping Rust results to the app's [Song] model.
 *
 * The engine is opt-in via the [RUST_LIBRARY_ENABLED] preference; while
 * disabled every query falls back to the MediaStore-backed repositories.
 */
class RustLibrary(context: Context) {
    private val appContext = context.applicationContext
    private val prefs = PreferenceManager.getDefaultSharedPreferences(context)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    @Volatile
    private var opened = false

    var isEnabled: Boolean
        get() = prefs.getBoolean(RUST_LIBRARY_ENABLED, false)
        set(value) {
            prefs.edit().putBoolean(RUST_LIBRARY_ENABLED, value).apply()
            if (value) scanIfNeeded(force = true)
        }

    /** Open the Rust database (idempotent). */
    fun ensureOpen(): Boolean {
        if (!opened) {
            opened = RustLib.openDatabase(appContext)
        }
        return opened
    }

    /** Filesystem roots walked by the Rust scanner. */
    fun scanRoots(): List<String> =
        listOf(Environment.getExternalStorageDirectory().absolutePath)
            .filter { File(it).exists() }

    /** Scan in the background when enabled and the index is empty (or forced). */
    fun scanIfNeeded(force: Boolean = false) {
        if (!isEnabled) return
        scope.launch {
            if (ensureOpen() && (force || RustLib.songCount() <= 0L)) {
                RustLib.scanLibrary(scanRoots(), force)
            }
        }
    }

    /** Rescan the library; returns the number of files seen, or -1 on failure. */
    suspend fun reload(force: Boolean = true): Int =
        if (ensureOpen()) RustLib.scanLibrary(scanRoots(), force) else -1

    // ------------------------------------------------------------------
    // Queries mapped to the app's Song model
    // ------------------------------------------------------------------

    private fun RustLib.RustSong.toSong(): Song = Song(
        id = id,
        data = path,
        title = title,
        trackNumber = track,
        year = year,
        size = size,
        duration = durationMs,
        dateAdded = dateAdded,
        rawDateModified = dateModified,
        albumId = albumId,
        albumName = album,
        artistId = 0,
        artistName = artists.firstOrNull() ?: "Unknown",
        albumArtistName = albumArtist,
        genreName = genres.firstOrNull(),
        resolvedFromFile = true,
    )

    suspend fun allSongs(): List<Song> = RustLib.allSongs().map { it.toSong() }

    suspend fun searchSongs(query: String): List<Song> =
        RustLib.search(query).map { it.toSong() }

    suspend fun songById(id: Long): Song? = RustLib.getSongById(id)?.toSong()

    suspend fun songsByIds(ids: List<Long>): List<Song> =
        RustLib.getSongsByIds(ids).map { it.toSong() }

    suspend fun songByPath(path: String): Song? = RustLib.getSongByPath(path)?.toSong()

    // ------------------------------------------------------------------
    // Album / artist / genre models built from the Rust index
    // ------------------------------------------------------------------

    // Multi-artist splitting mirrors the Rust scanner (artist.rs): split on
    // feat/ft/featuring/with/vs/and/&/x// and comma/semicolon separators,
    // preserving known aggregate names.
    private val artistSeparatorRegex = Regex(
        "(?i)\\s+(?:feat\\.?|ft\\.?|featuring|with|vs\\.?|and|&|x|/)\\s+|\\s*[,;]\\s*"
    )
    private val whitespaceRegex = Regex("\\s+")
    private val preservedArtistNames = setOf(
        "various artists", "various", "unknown artist", "unknown", "no artist",
        "none", "instrumental", "multiple artists", "various - various artists"
    )

    private fun splitArtists(raw: String): List<String> {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return listOf("Unknown")
        if (trimmed.lowercase() in preservedArtistNames) return listOf(trimmed)
        val parts = artistSeparatorRegex.split(trimmed)
            .map { whitespaceRegex.replace(it.trim(), " ") }
            .filter { it.isNotEmpty() }
        return parts.ifEmpty { listOf(trimmed) }
    }

    /** All indexed albums, mirroring splitIntoAlbums semantics. */
    suspend fun rustAlbums(): List<Album> {
        val albums = albumsFromRustSongs(RustLib.allSongs())
            .filter { it.songCount >= Preferences.minimumSongCountForAlbum }
        return with(AlbumSortMode.AllAlbums) { albums.sorted() }
    }

    suspend fun rustAlbumById(albumId: Long): Album? {
        val songs = RustLib.getSongsByAlbum(albumId)
        if (songs.isEmpty()) return null
        return albumFromRustSongs(albumId, songs)
    }

    /**
     * Indexed artists. Track artists are split per artist name, so a
     * multi-artist song is indexed under every credited artist; with
     * [onlyAlbumArtists] the grouping follows album-artist tags instead.
     */
    suspend fun rustArtists(onlyAlbumArtists: Boolean = false): List<Artist> {
        val rustSongs = RustLib.allSongs()
        val artistIds = RustLib.allArtists().associateBy { it.name }
        val albumArtistNames = mutableSetOf<String>()
        for (song in rustSongs) {
            song.albumArtist?.takeIf { it.isNotBlank() }?.let {
                albumArtistNames.addAll(splitArtists(it))
            }
        }
        val minimumSongCount = Preferences.minimumSongCountForArtist
        val filterSingles = Preferences.ignoreSingles

        val artists = if (onlyAlbumArtists) {
            rustSongs.flatMap { song ->
                song.albumArtist?.takeIf { it.isNotBlank() }
                    ?.let { raw -> splitArtists(raw).map { it to song } }
                    .orEmpty()
            }.groupBy({ it.first }, { it.second }).map { (name, songs) ->
                artistFromRustSongs(
                    id = artistIds[name]?.id ?: -1L,
                    name = name,
                    songs = songs,
                    filterSingles = filterSingles,
                    isAlbumArtist = true
                )
            }
        } else {
            rustSongs.flatMap { song -> song.artists.map { artist -> artist to song } }
                .groupBy({ it.first }, { it.second }).map { (name, songs) ->
                    artistFromRustSongs(
                        id = artistIds[name]?.id ?: -1L,
                        name = name,
                        songs = songs,
                        filterSingles = filterSingles,
                        isAlbumArtist = name in albumArtistNames
                    )
                }
        }.filter { it.songCount >= minimumSongCount }
        return with(ArtistSortMode.AllArtists) { artists.sorted() }
    }

    /** Resolve an artist by name, preferring album-artist grouping (detail pages). */
    suspend fun rustArtistByName(name: String): Artist? {
        val rustSongs = RustLib.allSongs()
        val albumArtistSongs = rustSongs.filter { song ->
            song.albumArtist?.let { name in splitArtists(it) } == true
        }
        val (songs, isAlbumArtist) = if (albumArtistSongs.isNotEmpty()) {
            albumArtistSongs to true
        } else {
            rustSongs.filter { name in it.artists } to false
        }
        if (songs.isEmpty()) return null
        return artistFromRustSongs(
            id = RustLib.allArtists().firstOrNull { it.name == name }?.id ?: -1L,
            name = name,
            songs = songs,
            filterSingles = Preferences.ignoreSingles,
            isAlbumArtist = isAlbumArtist
        )
    }

    suspend fun rustArtistById(id: Long): Artist? =
        rustArtists().firstOrNull { it.id == id }

    suspend fun rustGenres(): List<Genre> =
        RustLib.allGenres().map { Genre(it.id, it.name, it.songCount) }

    suspend fun rustGenreById(id: Long): Genre? =
        rustGenres().firstOrNull { it.id == id }

    suspend fun rustSongsByGenre(name: String): List<Song> =
        RustLib.getSongsByGenre(name).map { it.toSong() }

    private fun artistFromRustSongs(
        id: Long,
        name: String,
        songs: List<RustLib.RustSong>,
        filterSingles: Boolean,
        isAlbumArtist: Boolean
    ): Artist = Artist(
        id = id,
        albums = with(AlbumSortMode.ArtistAlbums) { albumsFromRustSongs(songs).sorted() },
        filterSingles = filterSingles,
        isAlbumArtist = isAlbumArtist,
        nameOverride = name
    )

    private fun albumsFromRustSongs(rustSongs: List<RustLib.RustSong>): List<Album> =
        rustSongs.groupBy { it.albumId }.map { (albumId, songs) ->
            albumFromRustSongs(albumId, songs)
        }

    /** Mirror of RealAlbumRepository.getAlbumFromSongs over Rust index rows. */
    private fun albumFromRustSongs(albumId: Long, rustSongs: List<RustLib.RustSong>): Album {
        val sorted = rustSongs.sortedWith(
            compareBy<RustLib.RustSong> { it.disc }.thenBy { it.track }
        )
        val songs = sorted.map { it.toSong() }
        var artistName: String? = null
        var albumArtistName: String? = null
        var minYear = Int.MAX_VALUE
        var minTrackNumber = Int.MAX_VALUE
        var firstSongIndex = 0
        songs.forEachIndexed { index, song ->
            if (artistName == null) artistName = song.artistName
            if (albumArtistName == null && song.albumArtistName != null) {
                albumArtistName = song.albumArtistName
            }
            if (song.year in 1..<minYear) minYear = song.year
            if (song.trackNumber > -1 && song.trackNumber < minTrackNumber) {
                minTrackNumber = song.trackNumber
                firstSongIndex = index
            }
        }
        return Album(
            id = albumId,
            artistName = artistName ?: Artist.UNKNOWN,
            albumArtistName = albumArtistName,
            year = if (minYear == Int.MAX_VALUE) 0 else minYear,
            firstSongIndex = firstSongIndex.coerceAtLeast(0),
            songs = songs
        )
    }
}
