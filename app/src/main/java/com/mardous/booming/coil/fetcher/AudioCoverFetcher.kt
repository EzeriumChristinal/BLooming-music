package com.mardous.booming.coil.fetcher

import android.content.SharedPreferences
import android.util.Log
import coil3.ImageLoader
import coil3.decode.DataSource
import coil3.decode.ImageSource
import coil3.fetch.FetchResult
import coil3.fetch.Fetcher
import coil3.fetch.SourceFetchResult
import coil3.request.Options
import com.kyant.taglib.TagLib
import com.mardous.booming.coil.cache.CoverCache
import com.mardous.booming.coil.model.AudioCover
import com.mardous.booming.coil.util.AudioCoverUtils
import com.mardous.booming.core.storage.StorageAccessManager
import com.mardous.booming.data.model.network.NetworkFeature
import com.mardous.booming.data.repository.Repository
import com.mardous.booming.extensions.media.asAlbumCoverUri
import com.mardous.booming.extensions.media.isArtistNameUnknown
import com.mardous.booming.util.ImageSize
import com.mardous.booming.util.PREFERRED_IMAGE_SIZE
import com.mardous.booming.util.Preferences.requireString
import java.io.ByteArrayInputStream
import java.io.IOException
import okio.buffer
import okio.source

class AudioCoverFetcher(
    private val loader: ImageLoader,
    private val options: Options,
    private val repository: Repository,
    private val storageAccessManager: StorageAccessManager,
    private val cover: AudioCover,
    private val imageSize: String,
    private val coverCache: CoverCache
) : Fetcher {

    private val contentResolver get() = options.context.contentResolver

    override suspend fun fetch(): FetchResult? {
        // Content-addressable cache key: same albumId + lastModified => same cover
        val cacheKey = coverCache.coverKey(cover.albumId, cover.lastModified)

        // 1. Check memory/disk cache first (fastest path, no FS read or decode)
        val cachedBytes = coverCache.getBytes(cacheKey)
        if (cachedBytes != null) {
            return SourceFetchResult(
                source = ImageSource(
                    source = ByteArrayInputStream(cachedBytes).source().buffer(),
                    fileSystem = options.fileSystem,
                    metadata = null
                ),
                mimeType = "image/jpeg",
                dataSource = DataSource.DISK
            )
        }

        val stream = try {
            if (cover.isIgnoreMediaStore || cover.uri.scheme == "file") {
                // File-backed song (e.g. Rust index): no MediaStore row exists,
                // read folder art or extract the embedded tag via the Rust engine.
                AudioCoverUtils.fallback(storageAccessManager, cover.path, cover.isUseFolderArt)
                    ?: rustCover(cover.path)
                    ?: contentResolver.openFileDescriptor(cover.uri, "r")?.use { fd ->
                        TagLib.getFrontCover(fd.dup().detachFd())?.data?.inputStream()
                    }
            } else {
                contentResolver.openInputStream(cover.albumId.asAlbumCoverUri())
                    ?: rustCover(cover.path)
            }
        } catch (e: IOException) {
            Log.e("AudioCoverFetcher", "Unable to decode cover image for ${cover.path}", e)
            null
        }

        if (stream == null &&
            !cover.artistName.isArtistNameUnknown() &&
            NetworkFeature.Images.Albums.isEnabled) {
            val imageUrl = if (cover.isAlbum) {
                repository.deezerAlbum(cover.artistName, cover.albumName)?.getBestImage(cover.albumName, imageSize)
                    ?: repository.deezerTrack(cover.artistName, cover.title)?.getBestImage(imageSize)
            } else {
                repository.deezerTrack(cover.artistName, cover.title)?.getBestImage(imageSize)
            }
            if (imageUrl != null) {
                val data = loader.components.map(imageUrl, options)
                val output = loader.components.newFetcher(data, options, loader)
                val (fetcher) = checkNotNull(output) { "no supported fetcher for $imageUrl" }
                return fetcher.fetch()
            }
        }

        if (stream == null) return null

        // Read stream into bytes and cache before returning
        val bytes = stream.readBytes()
        coverCache.putBytes(cacheKey, bytes)

        return SourceFetchResult(
            source = ImageSource(
                source = ByteArrayInputStream(bytes).source().buffer(),
                fileSystem = options.fileSystem,
                metadata = null
            ),
            mimeType = "image/jpeg",
            dataSource = DataSource.DISK
        )
    }

    /** Extract + cache the embedded cover via the Rust engine; null on failure. */
    private suspend fun rustCover(path: String) = runCatching {
        val coverPath = com.mardous.booming.rust.RustLib.coverFor(path, options.context)
            ?: return@runCatching null
        java.io.File(coverPath).inputStream()
    }.getOrNull()

    class Factory(
        private val preferences: SharedPreferences,
        private val repository: Repository,
        private val storageAccessManager: StorageAccessManager,
        private val coverCache: CoverCache
    ) : Fetcher.Factory<AudioCover> {
        override fun create(
            data: AudioCover,
            options: Options,
            imageLoader: ImageLoader
        ): Fetcher {
            return AudioCoverFetcher(
                loader = imageLoader,
                options = options,
                repository = repository,
                storageAccessManager = storageAccessManager,
                cover = data,
                imageSize = preferences.requireString(PREFERRED_IMAGE_SIZE, ImageSize.MEDIUM),
                coverCache = coverCache
            )
        }
    }
}
