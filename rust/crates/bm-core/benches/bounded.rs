//! Memory-safe, bounded benchmarks for bm-core.
//!
//! Design goals (no OOM):
//!   * every fixture is fixed-size and pre-allocated once;
//!   * iteration counts are fixed — no unbounded Criterion sampling;
//!   * input size is bounded (fixed song count, fixed PCM/pixel buffer);
//!   * ffmpeg fixtures are optional; if absent, benchmarks skip gracefully.
//!
//! Run: cargo bench -p bm-core --bench bounded
//! Or as tests: cargo test -p bm-core --release --test bounded  (each bench is a #[test])

use bm_core::db::Database;
use bm_core::metadata;
use bm_core::model::Song;
use bm_core::palette;
use bm_core::replaygain::{self, PcmEncoding};
use bm_core::scanner::{scan_library, ScanRoot};
use bm_core::shuffle::ImprovedShuffleOrder;
use bm_core::sort;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

const DB_SONGS: usize = 500;
const ITERS: usize = 30; // fixed, small — no unbounded sampling

fn make_song(n: usize) -> Song {
    Song {
        id: 0,
        path: PathBuf::from(format!(
            "/music/artist{}/album{}/track{:03}.mp3",
            n % 20,
            n % 50,
            n
        )),
        title: format!("Track {:03}", n),
        track_number: (n % 12) as i32 + 1,
        disc_number: 1,
        year: 2000 + (n % 25) as i32,
        size: 1_000_000 + n as u64,
        duration_ms: 180_000 + (n % 60_000) as u64,
        date_added: 1_700_000_000 + n as i64,
        date_modified: 1_700_000_000 + n as i64,
        album_id: (n % 50) as i64 + 1,
        album: format!("Album {}", n % 50),
        album_artist: Some(format!("Artist {}", n % 20)),
        artists: vec![format!("Artist {}", n % 20), format!("Guest {}", n % 7)],
        genres: vec![format!("Genre {}", n % 10)],
        extension: "mp3".to_string(),
        has_cover: n.is_multiple_of(2),
    }
}

/// Fixed-iteration timing: runs `f` `iters` times, returns (min_ms, mean_ms, max_ms).
fn time_iters<F>(iters: usize, mut f: F) -> (f64, f64, f64)
where
    F: FnMut(),
{
    let mut times = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        f();
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let min = times[0];
    let max = times[iters - 1];
    let mean: f64 = times.iter().sum::<f64>() / iters as f64;
    (min, mean, max)
}

/// Generate tagged mp3 fixtures with ffmpeg once per process. Skips when ffmpeg unavailable.
fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("bm-bounded-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let available = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if available {
            for i in 0..4 {
                let _ = Command::new("ffmpeg")
                    .args([
                        "-y",
                        "-loglevel",
                        "error",
                        "-f",
                        "lavfi",
                        "-i",
                        &format!("sine=frequency={}:duration=2", 440 + i * 30),
                        "-metadata",
                        &format!("title=Bench Song {i}"),
                        "-metadata",
                        &format!("artist=Artist {} & Guest {}", i % 3, i % 2),
                        "-metadata",
                        &format!("album=Bench Album {}", i % 4),
                        "-metadata",
                        "genre=Rock, Pop",
                        "-metadata",
                        "date=2024",
                        dir.join(format!("track{:02}.mp3", i)).to_str().unwrap(),
                    ])
                    .status();
            }
        } else {
            eprintln!("[bounded bench] ffmpeg not available; scanner/metadata/decode benches skip");
        }
        dir
    })
}

fn has_fixtures() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn bench_db_upsert_and_query() {
    let songs: Vec<Song> = (0..DB_SONGS).map(make_song).collect();
    let db = Database::in_memory().unwrap();

    let (min, mean, max) = time_iters(ITERS, || {
        let ids = db.upsert_songs(&songs).unwrap();
        assert_eq!(ids.len(), DB_SONGS);
    });
    println!(
        "[db] upsert_song x{DB_SONGS}: min={:.3}ms mean={:.3}ms max={:.3}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        let _ = db.all_songs().unwrap();
    });
    println!(
        "[db] all_songs x{DB_SONGS}: min={:.3}ms mean={:.3}ms max={:.3}ms",
        min, mean, max
    );

    let songs = db.all_songs().unwrap();
    let ids: Vec<i64> = songs.iter().map(|s| s.id).collect();
    let (min, mean, max) = time_iters(ITERS, || {
        let _ = db.songs_by_ids(&ids).unwrap();
    });
    println!(
        "[db] songs_by_ids x{DB_SONGS}: min={:.3}ms mean={:.3}ms max={:.3}ms",
        min, mean, max
    );
}

#[test]
fn bench_scanner() {
    if !has_fixtures() {
        println!("[scanner] skipped (no ffmpeg fixtures)");
        return;
    }
    let dir = fixture_dir();
    let roots = vec![ScanRoot::new(dir.to_path_buf())];

    let db = Database::in_memory().unwrap();
    scan_library(&db, &roots, true, None).unwrap();

    let (min, mean, max) = time_iters(ITERS, || {
        scan_library(&db, &roots, false, None).unwrap();
    });
    println!(
        "[scanner] scan_warm: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );
}

#[test]
fn bench_metadata_decode() {
    if !has_fixtures() {
        println!("[metadata] skipped (no ffmpeg fixtures)");
        return;
    }
    let path = fixture_dir().join("track00.mp3");

    let (min, mean, max) = time_iters(ITERS, || {
        metadata::read_tags(&path).unwrap();
    });
    println!(
        "[metadata] read_tags: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        metadata::probe_duration_ms(&path);
    });
    println!(
        "[metadata] probe_duration_ms: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );
}

#[test]
fn bench_dsp() {
    // Bounded: 0.5 s stereo s16 PCM, 256x256 RGBA pixels — fixed, small.
    let pcm: Vec<u8> = (0..44100 * 2 * 2).map(|i| (i % 251) as u8).collect();
    let pixels: Vec<u8> = (0..256 * 256 * 4).map(|i| ((i * 7) % 256) as u8).collect();

    let (min, mean, max) = time_iters(ITERS, || {
        let mut buf = pcm.clone();
        replaygain::apply_gain(&mut buf, PcmEncoding::Pcm16Le, -6.0);
    });
    println!(
        "[dsp] apply_gain_s16: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        palette::extract_palette(&pixels, 256, 256);
    });
    println!(
        "[dsp] extract_palette_256x256: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );
}

#[test]
fn bench_sort() {
    let names: Vec<String> = (0..1000)
        .map(|i| format!("The Artist {} Track {}", i % 100, i))
        .collect();

    let (min, mean, max) = time_iters(ITERS, || {
        let _: Vec<String> = names
            .iter()
            .map(|n| sort::normalize_for_sorting(n, true, "en"))
            .collect();
    });
    println!(
        "[sort] normalize_for_sorting_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        let mut v = names.clone();
        v.sort_by(|a, b| sort::natural_compare(a, b));
    });
    println!(
        "[sort] natural_sort_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );
}

#[test]
fn bench_shuffle() {
    let order = ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42);

    let (min, mean, max) = time_iters(ITERS, || {
        ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42);
    });
    println!(
        "[shuffle] create_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        let mut sum = 0i32;
        let mut idx = 0;
        for _ in 0..1000 {
            idx = order.next_index(idx);
            sum += idx;
        }
        assert!(sum >= 0);
    });
    println!(
        "[shuffle] iterate_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );
}
