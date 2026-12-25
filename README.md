# BLooming music

<p align="center">
  <img src="assets/logos/blooming-music-lockup.svg" alt="BLooming music logo" width="720"/>
</p>

a fork of Booming Music

<p align="center">
  <img src="assets/logos/blooming-music-mark.svg" alt="BLooming music app mark" width="120"/>
</p>

BLooming music scans music files from the filesystem, decodes audio with symphonia, and keeps a Rust core for library indexing, tag reading, cover art, shuffle order, sorting, queue management, and palette extraction.

## What it does

The app plays audio files from device storage. It walks configured music folders, reads tags with lofty, probes duration with symphonia, and maintains a SQLite index incrementally so only changed files are re-read. Songs index under every credited artist and genre, supporting multi-artist and multi-genre tracks.

It shows album art, artist pages, genre pages, and playlists. It supports gapless playback, shuffle, and repeat. It includes home screen widgets and Android Auto support.

## Build

The project uses Gradle with Kotlin for the app and Rust for the core engine.

### Prerequisites

- Android Studio or the Android SDK command-line tools
- Android NDK (for building the Rust native library)
- Rust toolchain with Android targets installed

### Build variants

App has three product flavors:

| Flavor | Network features | Built-in updater | Lyrically provider |
| --- | --- | --- | --- |
| github | On | On | On |
| fdroid | Off | Off | On |
| playstore | On | Off | Off |

Build debug APK:

```
./gradlew assembleGithubDebug
```

Build release APK:

```
./gradlew assembleGithubRelease
```

Release signing requires a keystore. Set KEYSTORE_FILE, KEY_ALIAS, KEY_PASSWORD & STORE_PASSWORD environment variables, or create a keystore.properties file in the project root.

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

Audio decoding happens in Rust. PCM samples convert to 16-bit signed integers before crossing the JNI boundary, avoiding a float array copy on the app side.

Cover art is served through a custom ContentProvider (CoverProvider) that extracts embedded pictures or folder art and caches them to disk.

## Performance

The Rust port targets responsiveness on large libraries: scanning and indexing stay off the UI thread; SQLite queries batch in one transaction with RETURNING id; read queries compute grouping in SQL instead of loading every song into Kotlin.

Representative criterion benchmarks (in-isolation averages over 5+ runs, 1000-song index):

| Benchmark | Time |
|-----------|------|
| db/upsert_song | ~183 µs |
| db/all_songs_1000 | ~3.9 ms |
| db/albums | ~534 µs |
| db/years | ~150 µs |
| scanner/scan_cold | ~827 µs |
| scanner/scan_warm | ~59 µs |

Numbers vary with hardware and concurrent load. Run `cargo bench -p bm-core --bench engine` on your machine.

### What changed vs. upstream MediaStore path

Independent scanner walks configured filesystem roots directly without MediaStore, so the library indexes even on storage MediaStore doesn't surface.

Multi-artist/multi-genre indexes each song under every credited artist and genre, split on feat/ft/featuring/with/vs/and/&/x/ and comma/semicolon separators, preserving aggregate names like "Various Artists".

SQL-side grouping computes artist/genre/year listings in SQLite (GROUP BY/HAVING) rather than loading all songs into Kotlin, so scrolling a huge library never queues frames.

Batched upserts insert songs in one multi-VALUES statement inside a single transaction with RETURNING id, avoiding per-song UPDATEs and SELECTs.

Cover cache uses content-addressable disk storage (FNV-1a keys) with a 100 MiB byte cap and smallest-file-first eviction; palette extraction runs off the main thread with per-image caching.

Decode in Rust: symphonia decodes directly to s16 PCM with ReplayGain applied on the Rust side, avoiding a float-array copy across the JNI boundary.

UI scale: a density-DPI slider applies immediately without restart.

## Credits

BLooming music builds on these projects:

- [Booming Music](https://github.com/mardous/BoomingMusic) - upstream Android music player this fork is based on (GPL-3.0-only)
- [symphonia](https://github.com/pdelaisse/symphonia) - audio decoder used by the Rust core
- [lofty](https://github.com/Acce/lofty) - audio tag reading
- [rusqlite](https://github.com/rusqlite/rusqlite) - SQLite storage for the library index
- [Jetpack Compose](https://developer.android.com/develop/ui/compose) - UI toolkit
- [Koin](https://insert-koin.io/) - dependency injection
- [Coil](https://coil-kt.github.io/coil/) - image loading for cover art
- [Android Media3 / ExoPlayer](https://developer.android.com/media/media3) - playback pipeline

## License

GPL-3.0-only. See LICENSE for details.