//! Criterion benchmarks for the bm-core engine.
//!
//! Import from `hotpath::criterion` (not `criterion`) so hotpath can wrap each
//! run with CPU/allocation/Callgrind reporting when its profiling features are
//! enabled; without them this is a plain Criterion suite.
//!
//! Run: `cargo bench -p bm-core`
//! Profile: `cargo bench -p bm-core --features hotpath/hotpath,hotpath/hotpath-alloc`

use bm_core::db::Database;
use bm_core::decode::SymphoniaDecoder;
use bm_core::metadata;
use bm_core::model::Song;
use bm_core::palette;
use bm_core::replaygain::{self, PcmEncoding};
use bm_core::scanner::{scan_library, ScanRoot};
use bm_core::shuffle::ImprovedShuffleOrder;
use bm_core::sort;
use hotpath::criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const DB_SONGS: usize = 1000;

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

/// Generate tagged mp3 fixtures with ffmpeg once per process. Benches that
/// need files skip gracefully when ffmpeg is unavailable.
fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("bm-bench-{}", std::process::id()));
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
        for i in 0..8 {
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
                .args(["-metadata", &format!("title=Bench Song {i}")])
                .args([
                    "-metadata",
                    &format!("artist=Artist {} & Guest {}", i % 3, i % 2),
                ])
                .args(["-metadata", &format!("album=Bench Album {}", i % 4)])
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

fn bench_db(c: &mut Criterion) {
    let db = populated_db();
    let mut group = c.benchmark_group("db");

    group.bench_function("upsert_song", |b| {
        b.iter_batched(
            || make_song(DB_SONGS + 1),
            |song| db.upsert_song(&song).unwrap(),
            BatchSize::SmallInput,
        )
    });
    group.bench_function("all_songs_1000", |b| b.iter(|| db.all_songs().unwrap()));
    group.bench_function("albums", |b| b.iter(|| db.albums().unwrap()));
    group.bench_function("artists", |b| b.iter(|| db.artists().unwrap()));
    group.bench_function("years", |b| b.iter(|| db.years().unwrap()));
    group.bench_function("genres", |b| b.iter(|| db.genres().unwrap()));
    group.bench_function("songs_by_artist", |b| {
        b.iter(|| db.songs_by_artist("Artist 3").unwrap())
    });
    group.bench_function("songs_by_genre", |b| {
        b.iter(|| db.songs_by_genre("Genre 2").unwrap())
    });
    group.bench_function("songs_by_album", |b| {
        b.iter(|| db.songs_by_album(5).unwrap())
    });
    group.bench_function("search_songs", |b| {
        b.iter(|| db.search_songs("Track 01").unwrap())
    });
    group.bench_function("song_by_id", |b| b.iter(|| db.song_by_id(10).unwrap()));
    group.bench_function("songs_by_ids_100", |b| {
        let ids: Vec<i64> = (1..=100).collect();
        b.iter(|| db.songs_by_ids(&ids).unwrap())
    });
    group.finish();
}

fn bench_scanner(c: &mut Criterion) {
    if !has_fixtures() {
        return;
    }
    let roots = [ScanRoot::new(fixture_dir())];
    let mut group = c.benchmark_group("scanner");

    group.bench_function("scan_cold", |b| {
        b.iter_batched(
            || Database::in_memory().unwrap(),
            |db| scan_library(&db, &roots, true, None).unwrap(),
            BatchSize::SmallInput,
        )
    });

    let db = Database::in_memory().unwrap();
    scan_library(&db, &roots, true, None).unwrap();
    group.bench_function("scan_warm", |b| {
        b.iter(|| scan_library(&db, &roots, false, None).unwrap())
    });
    group.finish();
}

fn bench_metadata_decode(c: &mut Criterion) {
    if !has_fixtures() {
        return;
    }
    let path = fixture_dir().join("track00.mp3");
    let mut group = c.benchmark_group("metadata");
    group.bench_function("read_tags", |b| {
        b.iter(|| metadata::read_tags(&path).unwrap())
    });
    group.bench_function("probe_duration_ms", |b| {
        b.iter(|| metadata::probe_duration_ms(&path))
    });
    group.finish();

    let mut group = c.benchmark_group("decode");
    group.bench_function("open_decode_all_mp3", |b| {
        b.iter(|| {
            let mut decoder = SymphoniaDecoder::open(&path).unwrap();
            decoder.decode_all().unwrap()
        })
    });
    group.finish();
}

fn bench_dsp(c: &mut Criterion) {
    // 0.5 s of stereo s16 PCM.
    let pcm: Vec<u8> = (0..44100 * 2 * 2).map(|i| (i % 251) as u8).collect();
    // 256x256 RGBA pixels.
    let pixels: Vec<u8> = (0..256 * 256 * 4).map(|i| ((i * 7) % 256) as u8).collect();
    let mut group = c.benchmark_group("dsp");

    group.bench_function("apply_gain_s16", |b| {
        b.iter_batched(
            || pcm.clone(),
            |mut buf| {
                replaygain::apply_gain(&mut buf, PcmEncoding::Pcm16Le, -6.0);
                buf
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("extract_palette_256x256", |b| {
        b.iter(|| palette::extract_palette(&pixels, 256, 256))
    });
    group.finish();
}

fn bench_sort(c: &mut Criterion) {
    let names: Vec<String> = (0..1000)
        .map(|i| format!("The Artist {} Track {}", i % 100, i))
        .collect();
    let mut group = c.benchmark_group("sort");

    group.bench_function("normalize_for_sorting_1000", |b| {
        b.iter(|| {
            names
                .iter()
                .map(|n| sort::normalize_for_sorting(n, true, "en"))
                .collect::<Vec<_>>()
        })
    });
    group.bench_function("natural_sort_1000", |b| {
        b.iter(|| {
            let mut v = names.clone();
            v.sort_by(|a, b| sort::natural_compare(a, b));
            v
        })
    });
    group.bench_function("sorted_by_media_name_1000", |b| {
        b.iter(|| {
            let mut v = names.clone();
            sort::sorted_by_media_name(&mut v, |n| n.clone(), true, "en");
            v
        })
    });
    group.finish();
}

fn bench_shuffle(c: &mut Criterion) {
    let order = ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42);
    let mut group = c.benchmark_group("shuffle");

    group.bench_function("create_1000", |b| {
        b.iter(|| ImprovedShuffleOrder::shuffled_with_first(0, 1000, 42))
    });
    group.bench_function("iterate_1000", |b| {
        b.iter(|| {
            let mut sum = 0i32;
            let mut idx = 0;
            for _ in 0..1000 {
                idx = order.next_index(idx);
                sum += idx;
            }
            sum
        })
    });
    group.bench_function("to_json_1000", |b| b.iter(|| order.to_json()));
    group.finish();
}

criterion_group!(
    benches,
    bench_db,
    bench_scanner,
    bench_metadata_decode,
    bench_dsp,
    bench_sort,
    bench_shuffle
);
criterion_main!(benches);
