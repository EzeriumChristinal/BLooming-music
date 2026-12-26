//! JNI bindings for the Android app.
//!
//! Kotlin side: `com.mardous.booming.rust.RustLib` (loads `libbm_jni`).
//!
//! API (all synchronous; call scanning/decoding from background threads):
//! - `openDatabase(path) -> int` / `closeDatabase()`
//! - `scan(roots: Array<String>, force: boolean) -> int` (files seen, -1 error)
//! - `songCount() -> long`
//! - `querySongs()/queryAlbums()/queryArtists()/queryGenres() -> String` (JSON)
//! - `searchSongs(q)/songsByArtist(n)/songsByGenre(n)/songsByAlbum(id) -> String`
//! - `coverForSong(path, cacheDir) -> String` (cached file path or null)
//! - `decodeOpen(path) -> long` (handle, 0 = fail), `decodeClose(handle)`,
//!   `decodeSpec(handle) -> int[2]`, `decodeDurationMs(handle) -> long`,
//!   `decodeNext(handle) -> float[] | null`, `decodeNextPcm(handle) -> byte[] | null`
//!   (little-endian s16 PCM), `decodeSeek(handle, seconds) -> double`
//! - `shuffleCreate(...) -> long` / `shuffleClose(handle)` / ... (shuffle order engine)
//! - `smartShuffleCreate(...) -> long` / `smartShuffleBuild(...) -> int[]` /
//!   `smartShuffleClose(handle)` / `smartShuffleLength(handle)` / ...
//! - `queryArtistIdByName(name) -> long`, `queryYears() -> String`
//!
//! Every exported function catches panics so a Rust bug can never crash the
//! host app through the FFI boundary; failures are reported as -1/0/null.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex};

use bm_core::db::Database;
use bm_core::decode::SymphoniaDecoder;
use bm_core::model::Song;
use bm_core::scanner::{scan_library, ScanRoot};
use bm_core::shuffle::{ImprovedShuffleOrder, INDEX_UNSET};
use bm_core::smart_shuffle::{LevelStats, SmartShuffleOrder, SongStats};
use jni::objects::{JClass, JObjectArray, JString};
use jni::sys::{jboolean, jbooleanArray, jbyteArray, jdouble, jfloat, jfloatArray, jint, jintArray, jlong, jlongArray, jobjectArray, jstring};
use jni::JNIEnv;
use serde_json::{json, Value};

// Global state

static DB: Mutex<Option<Database>> = Mutex::new(None);
static DB_PATH: Mutex<Option<String>> = Mutex::new(None);
static DECODERS: LazyLock<Mutex<HashMap<i64, SymphoniaDecoder>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SHUFFLES: LazyLock<Mutex<HashMap<i64, ImprovedShuffleOrder>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SMART_SHUFFLES: LazyLock<Mutex<HashMap<i64, SmartShuffleOrder>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static SMART_NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);
static NEXT_HANDLE: AtomicI64 = AtomicI64::new(1);

// Helpers

fn get_string_arg(env: &mut JNIEnv, value: &JString) -> Result<String, ()> {
    env.get_string(value)
        .map(String::from)
        .map_err(|_| ())
}

fn return_json(env: &JNIEnv, value: Value) -> jstring {
    match env.new_string(value.to_string()) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn return_empty_json(env: &JNIEnv) -> jstring {
    return_json(env, json!([]))
}

fn with_db<R>(f: impl FnOnce(&Database) -> Result<R, String>) -> Result<R, String> {
    let guard = DB.lock().map_err(|_| "db lock poisoned".to_string())?;
    match guard.as_ref() {
        Some(db) => f(db),
        None => Err("database not open".to_string()),
    }
}

fn song_to_json(song: &Song) -> Value {
    json!({
        "id": song.id,
        "path": song.path.to_string_lossy(),
        "title": song.title,
        "track": song.track_number,
        "disc": song.disc_number,
        "year": song.year,
        "size": song.size,
        "durationMs": song.duration_ms,
        "dateAdded": song.date_added,
        "dateModified": song.date_modified,
        "albumId": song.album_id,
        "album": song.album,
        "albumArtist": song.album_artist,
        "artists": song.artists,
        "genres": song.genres,
        "ext": song.extension,
        "hasCover": song.has_cover,
    })
}

fn songs_to_json(songs: &[Song]) -> Value {
    Value::Array(songs.iter().map(song_to_json).collect())
}

/// Run `f`, converting any panic into a default return value.
macro_rules! guarded {
    ($default:expr, $body:expr) => {{
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| $body));
        match result {
            Ok(v) => v,
            Err(_) => $default,
        }
    }};
}

// Database lifecycle

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_openDatabase(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jint {
    guarded!(-1, {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return -1,
        };
        match Database::open(Path::new(&path)) {
            Ok(db) => {
                if let Ok(mut guard) = DB.lock() {
                    *guard = Some(db);
                }
                if let Ok(mut guard) = DB_PATH.lock() {
                    *guard = Some(path);
                }
                0
            }
            Err(_) => -1,
        }
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_closeDatabase(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Ok(mut guard) = DB.lock() {
        *guard = None;
    }
}

// Scanning

/// The JNI `scan` entry point deliberately dereferences raw JNI pointers
/// (`jobjectArray` from the VM). This is safe because the references come from
/// the JNI environment and are validated before use.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_scan(
    mut env: JNIEnv,
    _class: JClass,
    roots: jobjectArray,
    force: jboolean,
) -> jint {
    guarded!(-1, {
        let mut root_list: Vec<ScanRoot> = Vec::new();
        if !roots.is_null() {
            // Safety: `roots` is a valid JNI local reference to an object array
            // (checked non-null above). Reinterpreting the raw JNI pointer as a
            // handle is an unsafe raw-pointer deref, isolated here per the FFI contract.
            let array = unsafe { JObjectArray::from_raw(roots) };
            let len = env.get_array_length(&array).unwrap_or(0);
            for i in 0..len {
                if let Ok(element) = env.get_object_array_element(&array, i) {
                    let js = JString::from(element);
                    if let Ok(s) = get_string_arg(&mut env, &js) {
                        root_list.push(ScanRoot::new(PathBuf::from(s)));
                    }
                }
            }
        }
        // Open once: use the same connection for the scan and expose it as the
        // shared handle so queries issued while scanning hit the live index.
        // WAL mode lets queries run concurrently with the scan on the same db
        // file. Only one connection is opened per scan (previously two).
        let path = match DB_PATH.lock() {
            Ok(g) => g.clone(),
            Err(_) => None,
        };
        let Some(path) = path else {
            return -1;
        };
        let needs_open = match DB.lock() {
            Ok(g) => g.is_none(),
            Err(_) => true,
        };
        if needs_open {
            if let Ok(db) = Database::open(Path::new(&path)) {
                if let Ok(mut g) = DB.lock() {
                    *g = Some(db);
                }
            }
        }
        let result = {
            let guard = match DB.lock() {
                Ok(g) => g,
                Err(_) => return -1,
            };
            let Some(db) = guard.as_ref() else { return -1; };
            match scan_library(db, &root_list, force != 0, None) {
                Ok(stats) => stats.files_seen as jint,
                Err(_) => -1,
            }
        };
        result
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songCount(
    _env: JNIEnv,
    _class: JClass,
) -> jlong {
    with_db(|db| db.song_count().map_err(|e| e.to_string()))
        .unwrap_or(0) as jlong
}

// Queries (JSON strings)

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_querySongs(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.all_songs()
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryAlbums(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.albums().map(|albums| {
                Value::Array(
                    albums
                        .iter()
                        .map(|a| {
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "artist": a.artist,
                                "year": a.year,
                                "songCount": a.song_count,
                                "hasCover": a.has_cover,
                                "firstTrackPath": a.first_track_path.to_string_lossy(),
                            })
                        })
                        .collect(),
                )
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryArtists(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.artists().map(|artists| {
                Value::Array(
                    artists
                        .iter()
                        .map(|a| {
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "songCount": a.song_count,
                                "albumCount": a.album_count,
                            })
                        })
                        .collect(),
                )
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

/// Artist id by name (COLLATE NOCASE), one row — no full scan.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryArtistIdByName(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
) -> jlong {
    guarded!(-1, {
        let name = match get_string_arg(&mut env, &name) {
            Ok(n) => n,
            Err(_) => return -1,
        };
        with_db(|db| {
            db.artist_id_by_name(&name)
                .map(|id| id.unwrap_or(-1) as jlong)
                .map_err(|e| e.to_string())
        })
        .unwrap_or(-1)
    })
}

/// Artists with at least `min_count` indexed songs, computed entirely in SQL.
/// Avoids loading every song into memory just to list artists.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryArtistsWithMinSongs(
    env: JNIEnv,
    _class: JClass,
    min_count: jlong,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.artists_with_min_songs(min_count).map(|artists| {
                Value::Array(
                    artists
                        .iter()
                        .map(|a| {
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "songCount": a.song_count,
                                "albumCount": a.album_count,
                            })
                        })
                        .collect(),
                )
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryGenres(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.genres().map(|genres| {
                Value::Array(
                    genres
                        .iter()
                        .map(|g| {
                            json!({
                                "id": g.id,
                                "name": g.name,
                                "songCount": g.song_count,
                            })
                        })
                        .collect(),
                )
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

/// Distinct release years with song counts, computed entirely in SQL.
/// Avoids loading every song into memory just to list years.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_queryYears(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.years().map(|years| {
                Value::Array(
                    years
                        .iter()
                        .map(|(year, count)| {
                            json!({
                                "year": year,
                                "songCount": count,
                            })
                        })
                        .collect(),
                )
            }).map_err(|e| e.to_string())
        }).unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_searchSongs(
    mut env: JNIEnv,
    _class: JClass,
    query: JString,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let query = match get_string_arg(&mut env, &query) {
            Ok(q) => q,
            Err(_) => return return_empty_json(&env),
        };
        let json = with_db(|db| {
            db.search_songs(&query)
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songsByArtist(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let name = match get_string_arg(&mut env, &name) {
            Ok(n) => n,
            Err(_) => return return_empty_json(&env),
        };
        let json = with_db(|db| {
            db.songs_by_artist(&name)
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songsByGenre(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let name = match get_string_arg(&mut env, &name) {
            Ok(n) => n,
            Err(_) => return return_empty_json(&env),
        };
        let json = with_db(|db| {
            db.songs_by_genre(&name)
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songsByAlbum(
    env: JNIEnv,
    _class: JClass,
    album_id: jlong,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.songs_by_album(album_id)
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

// Cover art

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_coverForSong(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    cache_dir: JString,
) -> jstring {
    guarded!(std::ptr::null_mut(), {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return std::ptr::null_mut(),
        };
        let cache_dir = match get_string_arg(&mut env, &cache_dir) {
            Ok(p) => p,
            Err(_) => return std::ptr::null_mut(),
        };
        match bm_core::cover::resolve_cover(Path::new(&path), Path::new(&cache_dir)) {
            Some(p) => match env.new_string(p.to_string_lossy().as_ref()) {
                Ok(s) => s.into_raw(),
                Err(_) => std::ptr::null_mut(),
            },
            None => std::ptr::null_mut(),
        }
    })
}

// ---------------------------------------------------------------------------
// PCM decoding (symphonia)
// ---------------------------------------------------------------------------

fn with_decoder<R: Default>(handle: jlong, f: impl FnOnce(&mut SymphoniaDecoder) -> R) -> R {
    let mut guard = match DECODERS.lock() {
        Ok(g) => g,
        Err(_) => return R::default(),
    };
    match guard.get_mut(&handle) {
        Some(decoder) => f(decoder),
        None => R::default(),
    }
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeOpen(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jlong {
    guarded!(0, {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return 0,
        };
        let decoder = match SymphoniaDecoder::open(Path::new(&path)) {
            Ok(d) => d,
            Err(_) => return 0,
        };
        let handle = NEXT_HANDLE.fetch_add(1, Ordering::SeqCst);
        match DECODERS.lock() {
            Ok(mut guard) => {
                guard.insert(handle, decoder);
                handle
            }
            Err(_) => 0,
        }
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeClose(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if let Ok(mut guard) = DECODERS.lock() {
        guard.remove(&handle);
    }
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeSpec(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jintArray {
    guarded!(std::ptr::null_mut(), {
        let spec = with_decoder(handle, |d| d.spec());
        let array = match env.new_int_array(2) {
            Ok(a) => a,
            Err(_) => return std::ptr::null_mut(),
        };
        let values = [spec.sample_rate as jint, spec.channels as jint];
        if env.set_int_array_region(&array, 0, &values).is_err() {
            return std::ptr::null_mut();
        }
        array.into_raw() as jintArray
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeDurationMs(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jlong {
    with_decoder(handle, |d| d.duration_ms().unwrap_or(0) as jlong)
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeNext(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jfloatArray {
    guarded!(std::ptr::null_mut(), {
        let chunk = with_decoder(handle, |d| d.next_chunk().ok().flatten());
        let samples = match chunk {
            Some(s) if !s.is_empty() => s,
            Some(_) | None => {
                // Empty chunk or end of stream: release the decoder handle so
                // it doesn't leak in the DECODERS map when the Kotlin side
                // doesn't call decodeClose.
                if let Ok(mut guard) = DECODERS.lock() {
                    guard.remove(&handle);
                }
                return std::ptr::null_mut();
            }
        };
        let array = match env.new_float_array(samples.len() as i32) {
            Ok(a) => a,
            Err(_) => return std::ptr::null_mut(),
        };
        if env.set_float_array_region(&array, 0, &samples).is_err() {
            return std::ptr::null_mut();
        }
        array.into_raw() as jfloatArray
    })
}

/// Decode the next chunk directly as little-endian s16 PCM bytes.
///
/// Uses [`SymphoniaDecoder::next_chunk_s16_bytes`] to avoid an intermediate
/// `Vec<i16>` allocation per chunk.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeNextPcm(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jbyteArray {
    guarded!(std::ptr::null_mut(), {
        match with_decoder(handle, |d| d.next_chunk_s16_bytes().ok().flatten()) {
            Some(s) if !s.is_empty() => {
                let array = match env.byte_array_from_slice(&s) {
                    Ok(a) => a,
                    Err(_) => return std::ptr::null_mut(),
                };
                array.into_raw() as jbyteArray
            }
            Some(_) | None => {
                // End of stream: release the decoder handle so it doesn't leak
                // in the DECODERS map when the Kotlin side doesn't call decodeClose.
                if let Ok(mut guard) = DECODERS.lock() {
                    guard.remove(&handle);
                }
                std::ptr::null_mut()
            }
        }
    })
}

/// Decode the next chunk, apply ReplayGain in f32, and return little-endian
/// s16 PCM bytes — all inside Rust. This replaces the Kotlin-side per-sample
/// f32→byte conversion loop and a second JNI crossing, cutting per-chunk
/// allocation and CPU during playback.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeNextPcmWithGain(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    gain_db: jfloat,
) -> jbyteArray {
    guarded!(std::ptr::null_mut(), {
        let chunk = with_decoder(handle, |d| d.next_chunk().ok().flatten());
        let mut samples = match chunk {
            Some(s) if !s.is_empty() => s,
            Some(_) | None => {
                // End of stream or empty chunk: release the decoder handle so
                // it doesn't leak in the DECODERS map when the Kotlin side
                // doesn't call decodeClose.
                if let Ok(mut guard) = DECODERS.lock() {
                    guard.remove(&handle);
                }
                return std::ptr::null_mut();
            }
        };
        let delta = if gain_db != 0.0 {
            10f64.powf(gain_db as f64 / 20.0) as f32
        } else {
            1.0
        };
        if delta.is_finite() && delta != 1.0 {
            for s in samples.iter_mut() {
                *s *= delta;
            }
        }
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            let v = s.clamp(-1.0, 1.0) * 32767.0;
            bytes.extend_from_slice(&(v as i16).to_le_bytes());
        }
        let array = match env.byte_array_from_slice(&bytes) {
            Ok(a) => a,
            Err(_) => return std::ptr::null_mut(),
        };
        array.into_raw() as jbyteArray
    })
}

/// Seek the decoder to `seconds`. Returns actual position in seconds, or -1.0
/// when the container does not support seeking.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_decodeSeek(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    seconds: jdouble,
) -> jdouble {
    with_decoder(handle, |d| d.seek_time(seconds).unwrap_or(-1.0))
}

// Shuffle order engine

fn with_shuffle<R: Default>(handle: jlong, f: impl FnOnce(&ImprovedShuffleOrder) -> R) -> R {
    let guard = match SHUFFLES.lock() {
        Ok(g) => g,
        Err(_) => return R::default(),
    };
    match guard.get(&handle) {
        Some(order) => f(order),
        None => R::default(),
    }
}

fn insert_shuffle(order: ImprovedShuffleOrder) -> jlong {
    let handle = NEXT_HANDLE.fetch_add(1, Ordering::SeqCst);
    match SHUFFLES.lock() {
        Ok(mut guard) => {
            guard.insert(handle, order);
            handle
        }
        Err(_) => 0,
    }
}

fn read_int_array(env: &JNIEnv, raw: jni::sys::jintArray) -> Result<Vec<i32>, ()> {
    if raw.is_null() {
        return Err(());
    }
    let array = unsafe { jni::objects::JIntArray::from_raw(raw as jni::sys::jarray) };
    let len = env.get_array_length(&array).map_err(|_| ())?;
    let mut buf = vec![0i32; len as usize];
    env.get_int_array_region(&array, 0, &mut buf)
        .map_err(|_| ())?;
    Ok(buf)
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleCreate(
    _env: JNIEnv,
    _class: JClass,
    length: jint,
    first_index: jint,
    seed: jlong,
) -> jlong {
    if length <= 0 {
        return 0;
    }
    insert_shuffle(ImprovedShuffleOrder::shuffled_with_first(
        first_index,
        length as usize,
        seed,
    ))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleCreateFromData(
    env: JNIEnv,
    _class: JClass,
    data: jni::sys::jintArray,
    seed: jlong,
) -> jlong {
    guarded!(0, {
        let data = match read_int_array(&env, data) {
            Ok(d) => d,
            Err(_) => return 0,
        };
        insert_shuffle(ImprovedShuffleOrder::from_shuffled(data, seed))
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleClose(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if let Ok(mut guard) = SHUFFLES.lock() {
        guard.remove(&handle);
    }
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleLength(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_shuffle(handle, |o| o.len() as jint)
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleNext(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index: jint,
) -> jint {
    with_shuffle(handle, |o| o.next_index(index))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shufflePrevious(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index: jint,
) -> jint {
    with_shuffle(handle, |o| o.previous_index(index))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleFirst(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_shuffle(handle, |o| o.first_index())
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleLast(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_shuffle(handle, |o| o.last_index())
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shufflePlayerIndex(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_shuffle(handle, |o| o.player_index())
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleSetPlayerIndex(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    value: jint,
) {
    with_shuffle(handle, |o| o.set_player_index(value));
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleInsert(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    insertion_index: jint,
    insertion_count: jint,
) -> jlong {
    if insertion_count <= 0 {
        return handle;
    }
    with_shuffle(handle, |o| {
        insert_shuffle(o.clone_and_insert(insertion_index, insertion_count as usize))
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleRemove(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index_from: jint,
    index_to_exclusive: jint,
) -> jlong {
    with_shuffle(handle, |o| {
        insert_shuffle(o.clone_and_remove(index_from, index_to_exclusive))
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleMove(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index_from: jint,
    index_to_exclusive: jint,
    new_index_from: jint,
) -> jlong {
    with_shuffle(handle, |o| {
        insert_shuffle(o.clone_and_move(index_from, index_to_exclusive, new_index_from))
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleClear(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jlong {
    with_shuffle(handle, |o| insert_shuffle(o.clone_and_clear()))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_shuffleToJson(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jstring {
    guarded!(std::ptr::null_mut(), {
        let json = with_shuffle(handle, |o| o.to_json());
        match env.new_string(json) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    })
}

// INDEX_UNSET is part of the JNI contract; keep it referenced.
#[allow(dead_code)]
const _UNSET: jint = INDEX_UNSET;

// ---------------------------------------------------------------------------
// ReplayGain tags
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_replayGainForSong(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    guarded!(std::ptr::null_mut(), {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return std::ptr::null_mut(),
        };
        match bm_core::metadata::read_replaygain(Path::new(&path)) {
            Ok(rg) => {
                let json = json!({
                    "trackGain": rg.track_gain,
                    "trackPeak": rg.track_peak,
                    "albumGain": rg.album_gain,
                    "albumPeak": rg.album_peak,
                });
                match env.new_string(json.to_string()) {
                    Ok(s) => s.into_raw(),
                    Err(_) => std::ptr::null_mut(),
                }
            }
            Err(_) => std::ptr::null_mut(),
        }
    })
}

// ---------------------------------------------------------------------------
// Palette extraction
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_extractPalette(
    env: JNIEnv,
    _class: JClass,
    pixels: jni::sys::jintArray,
    width: jint,
    height: jint,
) -> jstring {
    guarded!(std::ptr::null_mut(), {
        if width <= 0 || height <= 0 {
            return std::ptr::null_mut();
        }
        let (w, h) = (width as usize, height as usize);
        let argb = match read_int_array(&env, pixels) {
            Ok(p) => p,
            Err(_) => return std::ptr::null_mut(),
        };
        if argb.len() < w * h {
            return std::ptr::null_mut();
        }
        // ARGB int pixels -> RGBA bytes for the palette engine.
        let mut rgba = Vec::with_capacity(w * h * 4);
        for &p in argb.iter().take(w * h) {
            let p = p as u32;
            rgba.push(((p >> 16) & 0xFF) as u8);
            rgba.push(((p >> 8) & 0xFF) as u8);
            rgba.push((p & 0xFF) as u8);
            rgba.push((p >> 24) as u8);
        }
        match bm_core::palette::extract_palette(&rgba, w, h) {
            Some(pc) => {
                let json = json!({
                    "background": pc.background,
                    "primary": pc.primary,
                    "primaryText": pc.primary_text,
                    "secondaryText": pc.secondary_text,
                });
                match env.new_string(json.to_string()) {
                    Ok(s) => s.into_raw(),
                    Err(_) => std::ptr::null_mut(),
                }
            }
            None => std::ptr::null_mut(),
        }
    })
}

// ---------------------------------------------------------------------------
// ReplayGain dB computation and sample gain application
// ---------------------------------------------------------------------------

/// mode: 0 = off, 1 = album, 2 = track.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_replayGainDbForSong(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
    mode: jint,
    pre_amp: jfloat,
    pre_amp_without_tag: jfloat,
) -> jfloat {
    guarded!(0.0, {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return 0.0,
        };
        let mode = match mode {
            1 => bm_core::replaygain::ReplayGainMode::Album,
            2 => bm_core::replaygain::ReplayGainMode::Track,
            _ => bm_core::replaygain::ReplayGainMode::Off,
        };
        match bm_core::metadata::read_replaygain(Path::new(&path)) {
            Ok(rg) => bm_core::replaygain::compute_gain_db(
                mode,
                Some(&rg),
                pre_amp,
                pre_amp_without_tag,
            ),
            Err(_) => 0.0,
        }
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_applyGainToFloatArray(
    env: JNIEnv,
    _class: JClass,
    samples: jni::sys::jfloatArray,
    gain_db: jfloat,
) -> jfloatArray {
    guarded!(std::ptr::null_mut(), {
        if samples.is_null() {
            return std::ptr::null_mut();
        }
        let array = unsafe {
            jni::objects::JFloatArray::from_raw(samples as jni::sys::jarray)
        };
        let len = match env.get_array_length(&array) {
            Ok(l) => l,
            Err(_) => return std::ptr::null_mut(),
        };
        let mut buf = vec![0f32; len as usize];
        if env.get_float_array_region(&array, 0, &mut buf).is_err() {
            return std::ptr::null_mut();
        }
        let delta = 10f64.powf(gain_db as f64 / 20.0) as f32;
        if delta.is_finite() && gain_db != 0.0 {
            for s in buf.iter_mut() {
                *s *= delta;
            }
        }
        let out = match env.new_float_array(len) {
            Ok(a) => a,
            Err(_) => return std::ptr::null_mut(),
        };
        if env.set_float_array_region(&out, 0, &buf).is_err() {
            return std::ptr::null_mut();
        }
        out.into_raw() as jfloatArray
    })
}

// ---------------------------------------------------------------------------
// Single-song and id-based queries
// ---------------------------------------------------------------------------

fn read_long_array(env: &JNIEnv, raw: jlongArray) -> Result<Vec<i64>, ()> {
    if raw.is_null() {
        return Err(());
    }
    let array = unsafe { jni::objects::JLongArray::from_raw(raw as jni::sys::jarray) };
    let len = env.get_array_length(&array).map_err(|_| ())?;
    let mut buf = vec![0i64; len as usize];
    env.get_long_array_region(&array, 0, &mut buf)
        .map_err(|_| ())?;
    Ok(buf)
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songById(
    env: JNIEnv,
    _class: JClass,
    id: jlong,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            db.song_by_id(id).map(|song| match song {
                Some(s) => json!([song_to_json(&s)]),
                None => json!([]),
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songsByIds(
    env: JNIEnv,
    _class: JClass,
    ids: jlongArray,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let ids = match read_long_array(&env, ids) {
            Ok(v) => v,
            Err(_) => return return_empty_json(&env),
        };
        let json = with_db(|db| {
            db.songs_by_ids(&ids)
                .map(|songs| songs_to_json(&songs))
                .map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_songByPath(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let path = match get_string_arg(&mut env, &path) {
            Ok(p) => p,
            Err(_) => return return_empty_json(&env),
        };
        let json = with_db(|db| {
            db.song_by_path(Path::new(&path)).map(|song| match song {
                Some(s) => json!([song_to_json(&s)]),
                None => json!([]),
            }).map_err(|e| e.to_string())
        })
        .unwrap_or_else(|_| json!([]));
        return_json(&env, json)
    })
}

// ---------------------------------------------------------------------------
// Smart shuffle order engine
// ---------------------------------------------------------------------------

fn with_smart_shuffle<R: Default>(handle: jlong, f: impl FnOnce(&SmartShuffleOrder) -> R) -> R {
    let guard = match SMART_SHUFFLES.lock() {
        Ok(g) => g,
        Err(_) => return R::default(),
    };
    match guard.get(&handle) {
        Some(order) => f(order),
        None => R::default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_smart_shuffle_order(
    env: &mut JNIEnv,
    song_ids: jni::sys::jlongArray,
    plays: jni::sys::jlongArray,
    skips: jni::sys::jlongArray,
    favorited: jbooleanArray,
    last_played: jni::sys::jlongArray,
    artist_ids: jni::sys::jlongArray,
    genre_ids: jni::sys::jlongArray,
    durations: jni::sys::jlongArray,
) -> Result<Vec<i32>, ()> {
    let song_ids = match read_long_array(env, song_ids) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let plays = match read_long_array(env, plays) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let skips = match read_long_array(env, skips) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let last_played = match read_long_array(env, last_played) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let artist_ids = match read_long_array(env, artist_ids) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let genre_ids = match read_long_array(env, genre_ids) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let durations = match read_long_array(env, durations) {
        Ok(v) => v,
        Err(_) => return Err(()),
    };
    let n = song_ids.len();
    if plays.len() != n || skips.len() != n || last_played.len() != n
        || artist_ids.len() != n || genre_ids.len() != n || durations.len() != n
    {
        return Err(());
    }
    let favorited_arr = unsafe { jni::objects::JBooleanArray::from_raw(favorited as jni::sys::jarray) };
    let fav_len = env.get_array_length(&favorited_arr).unwrap_or(0);
    if fav_len != n as i32 {
        return Err(());
    }
    let mut fav_buf = vec![0u8; n];
    if env.get_boolean_array_region(&favorited_arr, 0, &mut fav_buf).is_err() {
        return Err(());
    }

    let mut stats = Vec::with_capacity(n);
    let mut level_stats: HashMap<String, LevelStats> = HashMap::new();
    for i in 0..n {
        let sid = song_ids[i];
        let plays_i = plays[i];
        let skips_i = skips[i];
        let fav = fav_buf[i] != 0;
        let lp = last_played[i];
        let aid = artist_ids[i];
        let gid = genre_ids[i];
        let dur = durations[i];
        stats.push(SongStats {
            song_id: sid,
            plays: plays_i,
            skips: skips_i,
            favorited: fav,
            last_played_ts: if lp > 0 { Some(lp) } else { None },
            artist_id: if aid > 0 { Some(aid) } else { None },
            genre_id: if gid > 0 { Some(gid) } else { None },
            duration_ms: if dur > 0 { Some(dur as u64) } else { None },
        });
        let artist_key = format!("a:{}", aid);
        let genre_key = format!("g:{}", gid);
        let entry = level_stats.entry(artist_key.clone()).or_default();
        entry.total_plays += plays_i;
        entry.total_skips += skips_i;
        entry.song_count += 1;
        let entry = level_stats.entry(genre_key).or_default();
        entry.total_plays += plays_i;
        entry.total_skips += skips_i;
        entry.song_count += 1;
    }

    let order = SmartShuffleOrder::build(&stats, &level_stats);
    Ok(order.order().to_vec())
}

/// Create a smart shuffle order and store it under a handle. Returns the
/// handle (jlong).
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleCreate(
    env: JNIEnv,
    _class: JClass,
    song_ids: jni::sys::jlongArray,
    plays: jni::sys::jlongArray,
    skips: jni::sys::jlongArray,
    favorited: jbooleanArray,
    last_played: jni::sys::jlongArray,
    artist_ids: jni::sys::jlongArray,
    genre_ids: jni::sys::jlongArray,
    durations: jni::sys::jlongArray,
) -> jlong {
    guarded!(0, {
        // Validate inputs and build stats
        let song_ids_arr = match read_long_array(&env, song_ids) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let plays_arr = match read_long_array(&env, plays) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let skips_arr = match read_long_array(&env, skips) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let last_played_arr = match read_long_array(&env, last_played) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let artist_ids_arr = match read_long_array(&env, artist_ids) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let genre_ids_arr = match read_long_array(&env, genre_ids) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let durations_arr = match read_long_array(&env, durations) {
            Ok(v) => v,
            Err(_) => return 0,
        };
        let n = song_ids_arr.len();
        if plays_arr.len() != n || skips_arr.len() != n || last_played_arr.len() != n
            || artist_ids_arr.len() != n || genre_ids_arr.len() != n || durations_arr.len() != n
        {
            return 0;
        }
        let favorited_arr = unsafe { jni::objects::JBooleanArray::from_raw(favorited as jni::sys::jarray) };
        let fav_len = env.get_array_length(&favorited_arr).unwrap_or(0);
        if fav_len != n as i32 {
            return 0;
        }
        let mut fav_buf = vec![0u8; n];
        if env.get_boolean_array_region(&favorited_arr, 0, &mut fav_buf).is_err() {
            return 0;
        }

        let mut stats = Vec::with_capacity(n);
        let mut level_stats: HashMap<String, LevelStats> = HashMap::new();
        for i in 0..n {
            let sid = song_ids_arr[i];
            let plays_i = plays_arr[i];
            let skips_i = skips_arr[i];
            let fav = fav_buf[i] != 0;
            let lp = last_played_arr[i];
            let aid = artist_ids_arr[i];
            let gid = genre_ids_arr[i];
            let dur = durations_arr[i];
            stats.push(SongStats {
                song_id: sid,
                plays: plays_i,
                skips: skips_i,
                favorited: fav,
                last_played_ts: if lp > 0 { Some(lp) } else { None },
                artist_id: if aid > 0 { Some(aid) } else { None },
                genre_id: if gid > 0 { Some(gid) } else { None },
                duration_ms: if dur > 0 { Some(dur as u64) } else { None },
            });
            let artist_key = format!("a:{}", aid);
            let genre_key = format!("g:{}", gid);
            let entry = level_stats.entry(artist_key.clone()).or_default();
            entry.total_plays += plays_i;
            entry.total_skips += skips_i;
            entry.song_count += 1;
            let entry = level_stats.entry(genre_key).or_default();
            entry.total_plays += plays_i;
            entry.total_skips += skips_i;
            entry.song_count += 1;
        }

        let order = SmartShuffleOrder::build(&stats, &level_stats);
        let handle = SMART_NEXT_HANDLE.fetch_add(1, Ordering::SeqCst);
        match SMART_SHUFFLES.lock() {
            Ok(mut guard) => {
                guard.insert(handle, order);
            }
            Err(_) => return 0,
        }
        handle
    })
}

/// Build a smart shuffle order and return the reordered indices as a
/// `jintArray`. No handle is created — this is a one-shot computation.
#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleBuild(
    mut env: JNIEnv,
    _class: JClass,
    song_ids: jni::sys::jlongArray,
    plays: jni::sys::jlongArray,
    skips: jni::sys::jlongArray,
    favorited: jbooleanArray,
    last_played: jni::sys::jlongArray,
    artist_ids: jni::sys::jlongArray,
    genre_ids: jni::sys::jlongArray,
    durations: jni::sys::jlongArray,
) -> jintArray {
    guarded!(std::ptr::null_mut(), {
        let order_arr = match build_smart_shuffle_order(
            &mut env,
            song_ids, plays, skips, favorited, last_played,
            artist_ids, genre_ids, durations,
        ) {
            Ok(arr) => arr,
            Err(()) => return std::ptr::null_mut(),
        };
        let array = match env.new_int_array(order_arr.len() as i32) {
            Ok(a) => a,
            Err(_) => return std::ptr::null_mut(),
        };
        if env.set_int_array_region(&array, 0, &order_arr).is_err() {
            return std::ptr::null_mut();
        }
        array.into_raw() as jintArray
    })
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleClose(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if let Ok(mut guard) = SMART_SHUFFLES.lock() {
        guard.remove(&handle);
    }
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleLength(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_smart_shuffle(handle, |o| o.len() as jint)
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleNext(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index: jint,
) -> jint {
    with_smart_shuffle(handle, |o| o.next_index(index))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShufflePrevious(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
    index: jint,
) -> jint {
    with_smart_shuffle(handle, |o| o.previous_index(index))
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleFirst(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_smart_shuffle(handle, |o| o.first_index())
}

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_smartShuffleLast(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) -> jint {
    with_smart_shuffle(handle, |o| o.last_index())
}


// Home screen data

#[no_mangle]
pub extern "C" fn Java_com_mardous_booming_rust_RustLib_homeSuggestions(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    guarded!(return_empty_json(&env), {
        let json = with_db(|db| {
            let songs = db.all_songs()
                .map(|songs| songs_to_json(&songs))
                .unwrap_or_else(|_| Value::Array(vec![]));
            let albums = db.albums()
                .map(|albums| {
                    Value::Array(
                        albums.iter().map(|a| {
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "artist": a.artist,
                                "year": a.year,
                                "songCount": a.song_count,
                                "hasCover": a.has_cover,
                            })
                        }).collect()
                    )
                }
                .unwrap_or_else(|_| Value::Array(vec![]));
            let artists = db.artists()
                .map(|artists| {
                    Value::Array(
                        artists.iter().map(|a| {
                            json!({
                                "id": a.id,
                                "name": a.name,
                                "songCount": a.song_count,
                                "albumCount": a.album_count,
                            })
                        }).collect()
                    )
                }
                .unwrap_or_else(|_| Value::Array(vec![]));
            let genres = db.genres()
                .map(|genres| {
                    Value::Array(
                        genres.iter().map(|g| {
                            json!({
                                "id": g.id,
                                "name": g.name,
                                "songCount": g.song_count,
                            })
                        }).collect()
                    )
                }
                .unwrap_or_else(|_| Value::Array(vec![]));

            Ok(json!({
                "songs": songs,
                "albums": albums,
                "artists": artists,
                "genres": genres,
            }))
        })
        .unwrap_or_else(|_| json!({
            "songs": [],
            "albums": [],
            "artists": [],
            "genres": [],
        }));
        return_json(&env, json)
    })
}
