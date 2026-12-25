//! Quick, reliable benchmarks for bm-core.
//!
//! Uses `std::time::Instant` with fixed iteration counts — no Criterion,
//! no hotpath, no unbounded sampling. Safe to run with `cargo bench` or
//! `cargo test --release` on memory-constrained boxes without OOM or timeout.
//!
//! Run: `cargo bench -p bm-core --bench quick`
//! Or as tests: `cargo test -p bm-core --release --test quick`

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

const DB_SONGS: usize = 500;
const ITERS: usize = 50;
const HEAVY_ITERS: usize = 2; // keep low: symphonia codec init is slow

fn make_song(n: usize) -> Song {
    Song {
        id: 0,
        path: PathBuf::from(format!(
            "/music/artist{}/album{}/track{n:03}.mp3",
            n % 20,
            n % 50
        )),
        title: format!("Track {n:03}"),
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

fn populated_db() -> Database {
    let db = Database::in_memory().unwrap();
    for n in 0..DB_SONGS {
        db.upsert_song(&make_song(n)).unwrap();
    }
    db
}

/// Timed iteration helper. Runs `f` `iters` times, returns (min_ms, mean_ms, max_ms).
fn time_iters<F>(iters: usize, mut f: F) -> (f64, f64, f64)
where
    F: FnMut(),
{
    let mut times: Vec<f64> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = std::time::Instant::now();
        f();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        times.push(elapsed);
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
        let dir = std::env::temp_dir().join(format!("bm-quick-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let available = Command::new("ffmpeg")
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !available {
            eprintln!("ffmpeg not available; scanner/metadata/decode benches disabled");
            return dir;
        }
        for i in 0..4 {
            let status = Command::new("ffmpeg")
                .args([
                    "-y",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency={}:duration=2", 440 + i * 30),
                ])
                .args(["-metadata", &format!("title=Quick Song {i}")])
                .args([
                    "-metadata",
                    &format!("artist=Artist {} & Guest {}", i % 3, i % 2),
                ])
                .args(["-metadata", &format!("album=Quick Album {}", i % 2)])
                .args(["-metadata", "genre=Rock, Pop"])
                .args(["-metadata", "date=2024"])
                .arg(dir.join(format!("track{i:02}.mp3")))
                .status();
            if !status.map(|s| s.success()).unwrap_or(false) {
                eprintln!("ffmpeg failed; scanner/metadata/decode benches disabled");
                return dir;
            }
        }
        dir
    })
}

fn has_fixtures() -> bool {
    fixture_dir().join("track00.mp3").is_file()
}

fn main() {
    println!("=== bm-core quick benchmarks ===");
    println!("db songs: {}, iters: {}", DB_SONGS, ITERS);
    println!();

    // ---------- db ----------
    println!("[db]");
    {
        let db = populated_db();
        let (min, mean, max) = time_iters(ITERS, || {
            db.upsert_song(&make_song(DB_SONGS + 1)).unwrap();
        });
        println!(
            "  upsert_song: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.all_songs().unwrap();
        });
        println!(
            "  all_songs_500: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.albums().unwrap();
        });
        println!(
            "  albums: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.artists().unwrap();
        });
        println!(
            "  artists: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.years().unwrap();
        });
        println!(
            "  years: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.genres().unwrap();
        });
        println!(
            "  genres: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.songs_by_artist("Artist 3").unwrap();
        });
        println!(
            "  songs_by_artist: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.songs_by_genre("Genre 2").unwrap();
        });
        println!(
            "  songs_by_genre: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.songs_by_album(5).unwrap();
        });
        println!(
            "  songs_by_album: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.search_songs("Track 01").unwrap();
        });
        println!(
            "  search_songs: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            db.song_by_id(10).unwrap();
        });
        println!(
            "  song_by_id: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let ids: Vec<i64> = (1..=50).collect();
        let (min, mean, max) = time_iters(ITERS, || {
            db.songs_by_ids(&ids).unwrap();
        });
        println!(
            "  songs_by_ids_50: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );
    }

    // ---------- scanner ----------
    if has_fixtures() {
        println!("[scanner]");
        let roots = [ScanRoot::new(fixture_dir())];
        let (min, mean, max) = time_iters(HEAVY_ITERS, || {
            let db = Database::in_memory().unwrap();
            scan_library(&db, &roots, true, None).unwrap();
        });
        println!(
            "  scan_cold: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let db = Database::in_memory().unwrap();
        scan_library(&db, &roots, true, None).unwrap();
        let (min, mean, max) = time_iters(ITERS, || {
            scan_library(&db, &roots, false, None).unwrap();
        });
        println!(
            "  scan_warm: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );
    } else {
        println!("[scanner] skipped (no ffmpeg fixtures)");
    }

    // ---------- metadata + decode ----------
    if has_fixtures() {
        println!("[metadata]");
        let path = fixture_dir().join("track00.mp3");
        let (min, mean, max) = time_iters(ITERS, || {
            metadata::read_tags(&path).unwrap();
        });
        println!(
            "  read_tags: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );

        let (min, mean, max) = time_iters(ITERS, || {
            metadata::probe_duration_ms(&path);
        });
        println!(
            "  probe_duration_ms: min={:.2}ms mean={:.2}ms max={:.2}ms",
            min, mean, max
        );
    } else {
        println!("[metadata] skipped (no ffmpeg fixtures)");
    }

    println!("[decode] skipped: symphonia codec registration is slow in this shell; run decode bench separately if needed");

    // ---------- dsp ----------
    println!("[dsp]");
    let pcm: Vec<u8> = (0..44100 * 2 * 2).map(|i| (i % 251) as u8).collect();
    let pixels: Vec<u8> = (0..256 * 256 * 4).map(|i| ((i * 7) % 256) as u8).collect();
    let (min, mean, max) = time_iters(ITERS, || {
        let mut buf = pcm.clone();
        replaygain::apply_gain(&mut buf, PcmEncoding::Pcm16Le, -6.0);
    });
    println!(
        "  apply_gain_s16: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        palette::extract_palette(&pixels, 256, 256);
    });
    println!(
        "  extract_palette_256x256: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    // ---------- sort ----------
    println!("[sort]");
    let names: Vec<String> = (0..1000)
        .map(|i| format!("The Artist {} Track {}", i % 100, i))
        .collect();
    let (min, mean, max) = time_iters(ITERS, || {
        let _ = names
            .iter()
            .map(|n| sort::normalize_for_sorting(n, true, "en"))
            .collect::<Vec<_>>();
    });
    println!(
        "  normalize_for_sorting_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let (min, mean, max) = time_iters(ITERS, || {
        let mut v = names.clone();
        v.sort_by(|a, b| sort::natural_compare(a, b));
    });
    println!(
        "  natural_sort_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    // ---------- shuffle ----------
    println!("[shuffle]");
    let (min, mean, max) = time_iters(ITERS, || {
        ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42);
    });
    println!(
        "  create_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    let order = ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42);
    let (min, mean, max) = time_iters(ITERS, || {
        let mut sum = 0i32;
        let mut idx = 0;
        for _ in 0..1000 {
            idx = order.next_index(idx);
            sum += idx;
        }
        let _ = sum;
    });
    println!(
        "  iterate_1000: min={:.2}ms mean={:.2}ms max={:.2}ms",
        min, mean, max
    );

    println!();
    println!("=== done ===");
}
