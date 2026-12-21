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

package com.mardous.booming.data.repository

import android.content.Context
import com.mardous.booming.R
import com.mardous.booming.data.SearchFilter
import com.mardous.booming.data.mapper.toSongs
import com.mardous.booming.data.model.Album
import com.mardous.booming.data.model.Artist
import com.mardous.booming.data.model.Genre
import com.mardous.booming.data.model.Song
import com.mardous.booming.data.model.search.SearchQuery
import com.mardous.booming.rust.RustLibrary
import com.mardous.booming.util.Preferences

interface SearchRepository {
    suspend fun searchAll(context: Context, query: SearchQuery, filter: SearchFilter?): List<Any>
    suspend fun searchGenreSongs(genreId: Long, query: String): List<Song>
    suspend fun searchPlaylistSongs(playlistId: Long, query: String): List<Song>
    suspend fun searchYearSongs(year: Int, query: String): List<Song>
    suspend fun searchFolderSongs(folderPath: String, query: String): List<Song>
}

class RealSearchRepository(
    private val albumRepository: RealAlbumRepository,
    private val songRepository: RealSongRepository,
    private val artistRepository: RealArtistRepository,
    private val playlistRepository: RealPlaylistRepository,
    private val genreRepository: GenreRepository,
    private val specialRepository: SpecialRepository,
    private val rustLibrary: RustLibrary? = null
) : SearchRepository {

    /** Rust index active: flag on and database open. Call from IO threads. */
    private val rustEnabled: Boolean
        get() = rustLibrary != null && Preferences.isRustLibraryEnabled && rustLibrary.ensureOpen()

    override suspend fun searchAll(context: Context, query: SearchQuery, filter: SearchFilter?): List<Any> {
        val results = ArrayList<Any>()
        if (!query.searched.isNullOrEmpty()) {
            if (filter != null) {
                if (query.filterMode != null) {
                    val filteredResults = filter.getResults(query.filterMode, query.searched)
                    if (filteredResults.isNotEmpty()) {
                        results.addAll(filteredResults)
                    }
                }
                // we do nothing if there is a filter but search mode is not valid
            } else {
                val isOnlyAlbumArtists = Preferences.onlyAlbumArtists
                when (query.filterMode) {
                    SearchQuery.FilterMode.Songs -> results.addAll(getSongs(query.searched))
                    SearchQuery.FilterMode.Albums -> results.addAll(getAlbums(query.searched))
                    SearchQuery.FilterMode.Artists -> results.addAll(getArtists(query.searched, isOnlyAlbumArtists))
                    SearchQuery.FilterMode.Genres -> results.addAll(getGenres(query.searched))
                    SearchQuery.FilterMode.Playlists -> results.addAll(getPlaylists(query.searched))
                    else -> {
                        results.addTitled(getSongs(query.searched), context.getString(R.string.songs_label))
                        results.addTitled(
                            getArtists(query.searched, isOnlyAlbumArtists),
                            if (isOnlyAlbumArtists)
                                context.getString(R.string.album_artists_label)
                            else context.getString(R.string.artists_label)
                        )
                        results.addTitled(getAlbums(query.searched), context.getString(R.string.albums_label))
                        results.addTitled(getGenres(query.searched), context.getString(R.string.genres_label))
                        results.addTitled(getPlaylists(query.searched), context.getString(R.string.playlists_label))
                    }
                }
            }
        }
        return results
    }

    override suspend fun searchGenreSongs(genreId: Long, query: String): List<Song> =
        if (rustEnabled) {
            rustLibrary!!.rustGenreById(genreId)
                ?.let { rustLibrary.rustSongsByGenre(it.name) }
                .orEmpty()
                .filter { it.title.contains(query, ignoreCase = true) }
        } else {
            genreRepository.songs(genreId, query)
        }

    override suspend fun searchPlaylistSongs(playlistId: Long, query: String): List<Song> =
        playlistRepository.searchPlaylistSongs(playlistId, query).toSongs()

    override suspend fun searchYearSongs(year: Int, query: String): List<Song> =
        specialRepository.songsByYear(year, query)

    override suspend fun searchFolderSongs(folderPath: String, query: String): List<Song> =
        specialRepository.songsByFolder(folderPath, query)

    private suspend fun getSongs(query: String): List<Song> =
        if (rustEnabled) {
            rustLibrary!!.searchSongs(query).ifEmpty { songRepository.songs(query) }
        } else {
            songRepository.songs(query)
        }

    private suspend fun getAlbums(query: String): List<Album> =
        if (rustEnabled) {
            rustLibrary!!.rustAlbums().filter { it.name.contains(query, ignoreCase = true) }
        } else {
            albumRepository.albums(query)
        }

    private suspend fun getArtists(query: String, isOnlyAlbumArtists: Boolean): List<Artist> =
        if (rustEnabled) {
            rustLibrary!!.rustArtists(onlyAlbumArtists = isOnlyAlbumArtists)
                .filter { it.name.contains(query, ignoreCase = true) }
        } else if (isOnlyAlbumArtists) {
            artistRepository.albumArtists(query)
        } else {
            artistRepository.artists(query)
        }

    private suspend fun getGenres(query: String): List<Genre> =
        if (rustEnabled) {
            rustLibrary!!.rustGenres().filter { it.name.contains(query, ignoreCase = true) }
        } else {
            genreRepository.genres(query)
        }
    private suspend fun getPlaylists(query: String) = playlistRepository.searchPlaylists(query)

    private fun MutableList<Any>.addTitled(results: List<Any>, header: String) {
        if (results.isNotEmpty()) {
            this.add(header)
            this.addAll(results)
        }
    }
}