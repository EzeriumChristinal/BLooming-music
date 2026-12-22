# Booming Music (fork)

This fork of Booming Music is an Android music player. It scans music files directly from the filesystem instead of relying on MediaStore, decodes audio with the symphonia decoder, and keeps a Rust core for library indexing, tag reading, cover art, shuffle order, sorting, queue management, and color palette extraction.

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

## License

GPL-3.0-only. See LICENSE for details.