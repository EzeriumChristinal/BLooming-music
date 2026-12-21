/*
 * Copyright (c) 2025 Christians Martínez Alvarado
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

package com.mardous.booming.coil.cache

import android.content.Context
import android.util.LruCache
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.security.MessageDigest

/**
 * Content-addressable cover artwork cache.
 *
 * Covers are keyed by a SHA-256 hash of (albumId, lastModified) so that:
 * - The same album cover is never read from disk more than once (deduplication)
 * - Covers persist across app restarts (disk cache)
 * - Changed covers are automatically invalidated (lastModified in key)
 *
 * Provides both an in-memory LRU cache (hot covers) and a disk cache
 * (cold covers) to avoid re-reading artwork from the filesystem on every
 * scroll. Raw image bytes are cached, so Coil can decode from memory
 * instead of re-reading from storage.
 */
class CoverCache(private val context: Context) {

    private val diskDir: File =
        File(context.cacheDir, "cover_cache").apply { mkdirs() }

    // Memory cache sized at ~1/8 of available VM memory, capped at 32 MB.
    private val memoryCache: LruCache<String, ByteArray> =
        LruCache<String, ByteArray>(
            ((Runtime.getRuntime().maxMemory() / 1024 / 8).coerceAtMost(32 * 1024L)).toInt()
        )

    /**
     * Compute a content-addressable key for a cover.
     * Same albumId + same lastModified => same key => cache hit.
     */
    fun coverKey(albumId: Long, lastModified: Long): String {
        val input = "$albumId:$lastModified"
        return MessageDigest
            .getInstance("SHA-256")
            .digest(input.toByteArray())
            .joinToString("") { "%02x".format(it) }
    }

    /** Get cached cover bytes, or null if not cached. */
    fun get(cacheKey: String): ByteArray? {
        return memoryCache.get(cacheKey) ?: diskGet(cacheKey)
    }

    /** Get cached cover bytes using albumId + lastModified, or null. */
    fun get(albumId: Long, lastModified: Long): ByteArray? {
        return get(coverKey(albumId, lastModified))
    }

    /** Put cover bytes into both memory and disk cache. */
    fun put(cacheKey: String, bytes: ByteArray) {
        memoryCache.put(cacheKey, bytes)
        diskPut(cacheKey, bytes)
    }

    /** Put cover bytes using albumId + lastModified. */
    fun put(albumId: Long, lastModified: Long, bytes: ByteArray) {
        put(coverKey(albumId, lastModified), bytes)
    }

    /** Remove a cover from both caches. */
    fun remove(cacheKey: String) {
        memoryCache.remove(cacheKey)
        diskDir.resolve(cacheKey + ".bin").delete()
    }

    fun remove(albumId: Long, lastModified: Long) {
        remove(coverKey(albumId, lastModified))
    }

    /** Alias for [get] with Bytes naming for call-site clarity. */
    fun getBytes(cacheKey: String): ByteArray? = get(cacheKey)

    fun getBytes(albumId: Long, lastModified: Long): ByteArray? = get(albumId, lastModified)

    /** Alias for [put] with Bytes naming for call-site clarity. */
    fun putBytes(cacheKey: String, bytes: ByteArray) = put(cacheKey, bytes)

    fun putBytes(albumId: Long, lastModified: Long, bytes: ByteArray) = put(albumId, lastModified, bytes)

    /** Clear all caches. */
    fun clear() {
        memoryCache.evictAll()
        diskDir.listFiles()?.forEach { it.delete() }
    }

    private fun diskGet(key: String): ByteArray? {
        val file = diskDir.resolve(key + ".bin")
        return if (file.exists()) {
            file.readBytes().also { bytes ->
                if (bytes.isNotEmpty()) {
                    memoryCache.put(key, bytes)
                }
            }
        } else {
            null
        }
    }

    private fun diskPut(key: String, bytes: ByteArray) {
        val file = diskDir.resolve(key + ".bin")
        FileOutputStream(file).use { os ->
            os.write(bytes)
        }
    }
}
