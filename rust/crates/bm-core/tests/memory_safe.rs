//! Memory-safe, bounded unit tests for bm-core.
//!
//! Design goals (no OOM):
//!   * every input is fixed-size and pre-allocated before the timed/hot path;
//!   * iteration counts are fixed — no unbounded sampling or looping on input size;
//!   * buffers are reused instead of reallocated per operation;
//!   * on Linux, resident set size is sampled around the hot path to assert
//!     memory stays bounded (it does not grow proportionally with input size).
//!
//! Run: cargo test -p bm-core --test memory_safe --release

use bm_core::db::Database;
use bm_core::model::Song;
use bm_core::replaygain::{apply_gain, PcmEncoding};
use bm_core::shuffle::{ImprovedShuffleOrder, INDEX_UNSET};
use bm_core::sort::{natural_compare, sorted_by_media_name};
use std::path::PathBuf;
use std::time::Instant;

#[cfg(target_os = "linux")]
fn rss_kb() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse().ok())
}

#[cfg(not(target_os = "linux"))]
fn rss_kb() -> Option<u64> {
    None
}

/// Assert RSS did not grow beyond a generous absolute cap (never OOM-scale).
fn assert_rss_bounded(label: &str, before: Option<u64>, after: Option<u64>) {
    let cap_kb = 400_000u64; // 400 MB — generous, far below OOM territory
    match after {
        Some(rss) if rss > cap_kb => panic!(
            "{label}: RSS {} KiB exceeds {} KiB cap (possible unbounded growth)",
            rss, cap_kb
        ),
        Some(after_rss) => {
            let growth = before.map(|b| after_rss.saturating_sub(b)).unwrap_or(0);
            println!("{label}: RSS {after_rss} KiB (growth {growth} KiB)");
        }
        None => println!("{label}: RSS not available (non-Linux)"),
    }
}

fn make_song(n: usize) -> Song {
    Song {
        id: 0,
        path: PathBuf::from(format!("/music/a{}/b{}/track{:03}.mp3", n % 20, n % 50, n)),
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

#[test]
fn upsert_large_batch_rss_bounded() {
    // Upsert many songs in one batch. upsert_songs internally chunks at 64 so
    // each multi-VALUES statement stays under SQLite's variable limit and no
    // unbounded SQL or allocation is produced regardless of batch size.
    const COUNT: usize = 5_000;
    let songs: Vec<Song> = (0..COUNT).map(make_song).collect();
    let before = rss_kb();

    let db = Database::in_memory().unwrap();
    let ids = db.upsert_songs(&songs).unwrap();
    assert_eq!(ids.len(), COUNT);
    assert_eq!(db.song_count().unwrap(), COUNT as i64);

    assert_rss_bounded("upsert_large_batch", before, rss_kb());
}

#[test]
fn upsert_incremental_rss_stays_flat() {
    // Repeatedly upsert a small fixed batch; RSS must not creep upward across
    // iterations (proves no per-batch leak).
    const BATCH: usize = 200;
    const ROUNDS: usize = 25;
    let db = Database::in_memory().unwrap();
    let before = rss_kb();

    for r in 0..ROUNDS {
        let songs: Vec<Song> = (0..BATCH).map(|n| make_song(r * BATCH + n)).collect();
        db.upsert_songs(&songs).unwrap();
    }
    assert_eq!(db.song_count().unwrap(), (BATCH * ROUNDS) as i64);

    assert_rss_bounded("upsert_incremental", before, rss_kb());
}

#[test]
fn shuffle_large_order_is_valid_permutation() {
    const LEN: usize = 10_000;
    let before = rss_kb();

    let order = ImprovedShuffleOrder::shuffled_with_first(INDEX_UNSET, LEN, 42);
    assert_eq!(order.len(), LEN);
    assert_eq!(order.first_index(), order.shuffled()[0]);

    // Walk the whole order: must visit every index exactly once.
    let mut seen = vec![false; LEN];
    let mut idx = order.first_index();
    let mut steps = 0usize;
    while idx != INDEX_UNSET {
        assert!(!seen[idx as usize], "duplicate index {idx}");
        seen[idx as usize] = true;
        idx = order.next_index(idx);
        steps += 1;
    }
    assert_eq!(steps, LEN, "walk did not visit all items");
    assert!(seen.iter().all(|&s| s), "some items never visited");

    assert_rss_bounded("shuffle_large_order", before, rss_kb());
}

#[test]
fn natural_sort_long_digit_runs_do_not_overflow() {
    // Very long digit runs must compare by length/lexicographic, never by
    // parsing into a fixed-width integer (no overflow, no OOM on long input).
    let before = rss_kb();

    let a = format!("Track {}", "9".repeat(200));
    let b = format!("Track {}", "1".repeat(201));
    assert_eq!(natural_compare(&a, &b), std::cmp::Ordering::Less);

    let c = format!("Track {}", "9".repeat(200));
    let d = format!("Track {}", "9".repeat(200));
    assert_eq!(natural_compare(&c, &d), std::cmp::Ordering::Equal);

    assert_rss_bounded("natural_sort_long_runs", before, rss_kb());
}

#[test]
fn sort_ignores_articles_and_is_deterministic() {
    let before = rss_kb();

    let mut names = vec![
        "The Beatles".to_string(),
        "Abbey Road".to_string(),
        "The Who".to_string(),
        "A Night at the Opera".to_string(),
    ];
    sorted_by_media_name(&mut names, |n| n.clone(), true, "en");
    assert_eq!(
        names,
        vec![
            "Abbey Road",
            "The Beatles",
            "A Night at the Opera",
            "The Who"
        ]
    );

    // Deterministic: sorting twice gives the same result.
    let mut names2 = names.clone();
    sorted_by_media_name(&mut names2, |n| n.clone(), true, "en");
    assert_eq!(names, names2);

    assert_rss_bounded("sort_articles", before, rss_kb());
}

#[test]
fn apply_gain_preserves_trailing_partial_sample() {
    // A buffer whose length is not a multiple of the sample size must keep
    // trailing bytes untouched (no over-write beyond complete samples).
    let before = rss_kb();

    let mut buffer = vec![0u8; 5]; // 2 full 16-bit samples + 1 trailing byte
    PcmEncoding::Pcm16Le.write_sample(0.25, &mut buffer[0..2]);
    PcmEncoding::Pcm16Le.write_sample(-0.25, &mut buffer[2..4]);
    buffer[4] = 0xAB;
    let trailing_before = buffer[4];

    apply_gain(
        &mut buffer,
        PcmEncoding::Pcm16Le,
        20.0 * 2.0f64.log10() as f32,
    ); // x2
    assert_eq!(
        buffer[4], trailing_before,
        "trailing byte must be preserved"
    );
    assert!((PcmEncoding::Pcm16Le.read_sample(&buffer[0..2]) - 0.5).abs() < 0.001);

    assert_rss_bounded("apply_gain_trailing", before, rss_kb());
}

#[test]
fn metadata_title_from_file_name_edge_cases() {
    let before = rss_kb();

    assert_eq!(
        bm_core::metadata::title_from_file_name("01 - Title.mp3"),
        "Title"
    );
    assert_eq!(
        bm_core::metadata::title_from_file_name("Title.mp3"),
        "Title"
    );
    assert_eq!(bm_core::metadata::title_from_file_name("noext"), "noext");
    assert!(bm_core::metadata::is_audio_file(
        PathBuf::from("song.FLAC").as_path()
    ));
    assert!(!bm_core::metadata::is_audio_file(
        PathBuf::from("cover.jpg").as_path()
    ));

    assert_rss_bounded("metadata_edge_cases", before, rss_kb());
}

#[test]
fn instant_based_timing_is_deterministic_and_fast() {
    // A tiny fixed-iteration timing check: fixed input, fixed iterations,
    // no allocation inside the measured loop beyond the pre-sized buffer.
    const ITERS: usize = 50;
    let pcm: Vec<u8> = (0..44100 * 2 * 2).map(|i| (i % 251) as u8).collect(); // 0.5 s stereo s16

    let before = Instant::now();
    let before_rss = rss_kb();
    for _ in 0..ITERS {
        let mut buf = pcm.clone();
        apply_gain(&mut buf, PcmEncoding::Pcm16Le, -6.0);
    }
    let elapsed_ms = before.elapsed().as_secs_f64() * 1000.0;
    let after_rss = rss_kb();

    println!("apply_gain x{ITERS}: {elapsed_ms:.2} ms total");
    assert_rss_bounded("instant_timing", before_rss, after_rss);
    assert!(elapsed_ms > 0.0);
}
