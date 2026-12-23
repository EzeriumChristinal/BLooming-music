# BLooming music

a fork of Booming Music

BLooming music is an Android music player. It scans music files directly from the filesystem instead of relying on MediaStore, decodes audio with the symphonia decoder, and keeps a Rust core for library indexing, tag reading, cover art, shuffle order, sorting, queue management, and color palette extraction.

## What it does

The app plays audio files from device storage. It walks configured music folders, reads audio tags with lofty, probes duration with symphonia, and maintains a SQLite index incrementally so only changed files are re-read. Songs are indexed under every credited artist and genre, supporting multi-artist and multi-genre tracks.

The app shows album art, artist pages, genre pages, and playlists. It supports gapless playback, shuffle, and repeat. It includes home screen widgets and Android Auto support.

## Build

The project uses Gradle with Kotlin for the app and Rust for the core engine.

### Prerequisites

- Android Studio or the Android SDK command-line tools
- Android NDK (for building the Rust native library)
- Rust toolchain with Android targets installed

### Build variants

The app has three product flavors:

| Flavor | Network features | Built-in updater | Lyrically provider |
|--------|-----------------|------------------|-------------------|
| github | On | On | On |
| fdroid | Off | Off | On |
| playstore | On | Off | Off |

Build a debug APK:

./gradlew assembleGithubDebug

Build a release APK:

./gradlew assembleGithubRelease

Release signing requires a keystore. Set KEYSTORE_FILE, KEY_ALIAS, KEY_PASSWORD, and STORE_PASSWORD environment variables, or create a keystore.properties file in the project root.

### Rust targets

The Rust core builds for four Android ABIs: arm64-v8a, armeabi-v7a, x86_64, and x86. The NDK clang toolchain compiles the C dependencies (rusqlite uses bundled SQLite).

## Project structure

```
BoomingMusic/
├── app/
│   ├── src/main/
│   │   ├── java/com/mardous/booming/
│   │   ├── res/
│   │   └── AndroidManifest.xml
│   ├── src/shared/java/
│   └── build.gradle.kts
├── rust/
│   ├── crates/bm-core/
│   └── crates/bm-jni/
├── build.gradle.kts
├── settings.gradle.kts
└── local.properties
```

## Rust core

The Rust core replaces the MediaStore extractor/decoder pipeline and ExoPlayer components:

- bm-core: Library scanning, tag reading (lofty), SQLite storage (rusqlite), audio decoding (symphonia), ReplayGain, palette extraction, shuffle engine, sort engine, queue management
- bm-jni: JNI bindings exposing the Rust engine to the Kotlin app

The core is opt-in. When disabled, the app falls back to MediaStore-backed repositories.

## Architecture

The app uses Jetpack Compose for the UI and Koin for dependency injection. The Rust core owns the library index in a SQLite database, and the Kotlin layer queries it through JNI.

Audio decoding happens in Rust. Decoded PCM samples are converted to 16-bit signed integers on the Rust side before crossing the JNI boundary, avoiding a float array copy on the app side.

Cover art is served through a custom ContentProvider (CoverProvider) that extracts embedded pictures or folder art and caches them to disk.

## Performance

The Rust port targets responsiveness on large libraries: scanning and indexing stay off the UI thread, SQLite queries are batched (multi-VALUES INSERT, single transaction, RETURNING id), and read queries compute grouping in SQL instead of loading every song into Kotlin.

Representative criterion benchmarks (in-isolation averages over 5+ runs, 1000-song index):

| Benchmark | Time |
|-----------|------|
| db/upsert_song | ~183 µs |
| db/all_songs_1000 | ~3.9 ms |
| db/albums | ~534 µs |
| db/years | ~150 µs |
| scanner/scan_cold | ~827 µs |
| scanner/scan_warm | ~59 µs |

Numbers vary with hardware and concurrent load; measure with `cargo bench -p bm-core --bench engine` on your machine.

### What changed vs. upstream MediaStore path

- Independent scanner: walks configured filesystem roots directly (no MediaStore dependency), so the library is indexed even on devices/storage MediaStore doesn't surface.
- Multi-artist/multi-genre: each song is indexed under every credited artist and genre, split on feat/ft/featuring/with/vs/and/&/x/ and comma/semicolon separators, preserving aggregate names like "Various Artists".
- SQL-side grouping: artist/genre/year listings are computed in SQLite (GROUP BY/HAVING) rather than loading all songs into memory and grouping in Kotlin — no frame queue while scrolling a huge library.
- Batched upserts: songs are inserted in one multi-VALUES statement inside a single transaction with RETURNING id, avoiding per-song UPDATEs and SELECTs.
- Cover cache: content-addressable disk cache (FNV-1a keys) with a 100 MiB byte cap and smallest-file-first eviction; palette extraction runs off the main thread with per-image caching.
- Decode in Rust: symphonia decodes directly to s16 PCM with ReplayGain applied on the Rust side, avoiding a float-array copy across the JNI boundary.
- UI scale: a density-DPI slider applies immediately without restart.

## Credits

BLooming music builds on these projects:

- [Booming Music](https://github.com/mardous/BoomingMusic) — upstream Android music player this fork is based on (GPL-3.0-only)
- [symphonia](https://github.com/pdelaisse/symphonia) — audio decoder used by the Rust core
- [lofty](https://github.com/Acce/lofty) — audio tag reading
- [rusqlite](https://github.com/rusqlite/rusqlite) — SQLite storage for the library index
- [Jetpack Compose](https://developer.android.com/develop/ui/compose) — UI toolkit
- [Koin](https://insert-koin.io/) — dependency injection
- [Coil](https://coil-kt.github.io/coil/) — image loading for cover art
- [Android Media3 / ExoPlayer](https://developer.android.com/media/media3) — playback pipeline

## License

GPL-3.0-only. See LICENSE for details.
