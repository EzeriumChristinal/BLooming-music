/*
 * Copyright (c) 2024 Christians Martínez Alvarado
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 */

package com.mardous.booming.data.repository

import androidx.media3.common.MediaItem
import com.mardous.booming.data.model.Song
import com.mardous.booming.rust.RustLibrary
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking

/**
 * [SongRepository] decorator that serves library queries from the Rust engine
 * when [RustLibrary.isEnabled], falling back to the MediaStore-backed delegate
 * otherwise or while the Rust index is still empty.
 */
class RustSongRepository(
    private val delegate: SongRepository,
    private val rust: RustLibrary,
) : SongRepository by delegate {

    override fun songs(): List<Song> {
        if (!rust.isEnabled || !rust.ensureOpen()) return delegate.songs()
        val songs = runBlocking(Dispatchers.IO) { rust.allSongs() }
        return songs.ifEmpty { delegate.songs() }
    }

    override fun songs(query: String): List<Song> {
        if (!rust.isEnabled || !rust.ensureOpen()) return delegate.songs(query)
        val songs = runBlocking(Dispatchers.IO) { rust.searchSongs(query) }
        return songs.ifEmpty { delegate.songs(query) }
    }

    override fun song(songId: Long): Song {
        if (!rust.isEnabled || !rust.ensureOpen()) return delegate.song(songId)
        return runBlocking(Dispatchers.IO) { rust.songById(songId) }
            ?: delegate.song(songId)
    }

    override fun songs(songIds: List<Long>): List<Song> {
        if (!rust.isEnabled || !rust.ensureOpen()) return delegate.songs(songIds)
        val rustSongs = runBlocking(Dispatchers.IO) { rust.songsByIds(songIds) }
        if (rustSongs.size == songIds.size) return rustSongs
        // Ids missing from the Rust index (e.g. MediaStore playlists created
        // before the migration) are resolved through the delegate.
        val found = rustSongs.map { it.id }.toSet()
        val missing = songIds.filter { it !in found }
        return rustSongs + if (missing.isEmpty()) emptyList() else delegate.songs(missing)
    }

    override fun songByFilePath(filePath: String, ignoreLibrarySettings: Boolean): Song {
        if (!rust.isEnabled || !rust.ensureOpen()) {
            return delegate.songByFilePath(filePath, ignoreLibrarySettings)
        }
        return runBlocking(Dispatchers.IO) { rust.songByPath(filePath) }
            ?: delegate.songByFilePath(filePath, ignoreLibrarySettings)
    }

    /**
     * The delegate implements this with a direct MediaStore _ID query, which
     * cannot see Rust-indexed songs. Resolve Rust ids here and only forward
     * the genuinely missing items to the delegate.
     */
    override suspend fun songsByMediaItems(
        mediaItems: List<MediaItem>,
        ignoreLibrarySettings: Boolean
    ): Pair<List<Song>, List<MediaItem>> {
        if (!rust.isEnabled || !rust.ensureOpen()) {
            return delegate.songsByMediaItems(mediaItems, ignoreLibrarySettings)
        }
        val rustSongs = rust.songsByIds(mediaItems.mapNotNull { it.mediaId.toLongOrNull() })
        val foundIds = rustSongs.mapTo(mutableSetOf()) { it.id }
        val missing = mediaItems.filter { it.mediaId.toLongOrNull() !in foundIds }
        if (missing.isEmpty()) return rustSongs to emptyList()
        val (delegateSongs, stillMissing) =
            delegate.songsByMediaItems(missing, ignoreLibrarySettings)
        return rustSongs + delegateSongs to stillMissing
    }

    override suspend fun songByMediaItem(
        mediaItem: MediaItem?,
        ignoreLibrarySettings: Boolean
    ): Song {
        if (rust.isEnabled && rust.ensureOpen()) {
            val song = mediaItem?.mediaId?.toLongOrNull()?.let { rust.songById(it) }
            if (song != null) return song
        }
        return delegate.songByMediaItem(mediaItem, ignoreLibrarySettings)
    }
}
