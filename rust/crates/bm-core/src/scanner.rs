//! Independent filesystem library scanner.
//!
//! Walks music roots, reads tags directly from each file, and maintains the
//! SQLite index incrementally (only files whose size/mtime changed are
//! re-read). No MediaStore dependency.

use std::collections::HashMap;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lofty::file::FileType;
use walkdir::WalkDir;

use crate::db::{Database, ScanStats};
use crate::metadata::{is_audio_file, probe_duration_ms_from_file, read_tags_from, song_from_file};

/// How many songs to accumulate before flushing a batch upsert.
///
/// Kept small (64) because `Database::upsert_songs` binds ~14 variables per
/// song in a single multi-VALUES statement, and SQLite's default bound-variable
/// limit is 999 (64 * 14 = 896). A larger batch would overflow the limit and
/// fail mid-scan. Chunks still share one transaction per batch for fsync
/// amortization.
const BATCH_SIZE: usize = 64;

/// A music root to scan, e.g. `/storage/emulated/0/Music`.
#[derive(Debug, Clone)]
pub struct ScanRoot {
    pub path: PathBuf,
}

impl ScanRoot {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// A file started being processed (path, current, total unknown).
    FileStarted(PathBuf),
    /// A batch of songs was committed to the index (path count).
    BatchCommitted(usize),
    /// Whole scan finished.
    Finished,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Size and mtime from a single `stat` call.
#[derive(Clone, Copy, Default)]
struct FileMeta {
    size: i64,
    mtime: i64,
}

fn stat_file(path: &Path) -> Option<FileMeta> {
    let meta = path.metadata().ok()?;
    let size = meta.len() as i64;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some(FileMeta { size, mtime })
}

/// Scan all roots and update the database index.
///
/// Files whose (size, mtime) match the index are skipped. Rows for files that
/// no longer exist are removed. Tag read failures are counted, not fatal.
/// Songs are committed in batches (see [`BATCH_SIZE`]) inside a single
/// transaction per batch instead of one transaction per song.
pub fn scan_library(
    db: &Database,
    roots: &[ScanRoot],
    force: bool,
    mut on_event: Option<&mut dyn FnMut(ScanEvent)>,
) -> anyhow::Result<ScanStats> {
    let mut stats = ScanStats::default();
    let index = db.scan_index()?;
    // Hash-based lookups keep scanning O(n) instead of O(n²) on large libraries.
    // We remove entries as we see them; anything left after the scan was not
    // seen and is a candidate for removal — so we need only one map instead of
    // a map plus a set.
    let mut index_by_path: HashMap<String, (i64, i64, i64)> = index
        .iter()
        .map(|(id, path, size, mtime)| (path.clone(), (*id, *size, *mtime)))
        .collect();
    // Pending songs waiting to be committed in a batch.
    let mut pending: Vec<crate::model::Song> = Vec::with_capacity(BATCH_SIZE);

    fn flush_batch(
        db: &Database,
        pending: &mut Vec<crate::model::Song>,
        on_event: &mut Option<&mut dyn FnMut(ScanEvent)>,
    ) -> anyhow::Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        let n = pending.len();
        db.upsert_songs(pending)?;
        pending.clear();
        if let Some(cb) = on_event.as_mut() {
            cb(ScanEvent::BatchCommitted(n));
        }
        Ok(())
    }

    for root in roots {
        if !root.path.exists() {
            continue;
        }
        for entry in WalkDir::new(&root.path).follow_links(false).into_iter() {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    stats.files_failed += 1;
                    continue;
                }
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !is_audio_file(path) {
                continue;
            }
            stats.files_seen += 1;
            if let Some(cb) = on_event.as_mut() {
                cb(ScanEvent::FileStarted(path.to_path_buf()));
            }

            let path_str = path.to_string_lossy().into_owned();
            // One stat call yields both size and mtime.
            let meta = match stat_file(path) {
                Some(m) => m,
                None => {
                    stats.files_failed += 1;
                    continue;
                }
            };

            // Remove from index map as we see each file; anything left after
            // the scan was not seen and is a candidate for removal.
            let known = index_by_path.remove(&path_str);

            match known {
                Some((_, known_size, known_mtime))
                    if !force && known_size == meta.size && known_mtime == meta.mtime =>
                {
                    stats.files_skipped += 1;
                    continue;
                }
                Some((_, _, _)) => stats.files_updated += 1,
                None => stats.files_new += 1,
            }

            // Read tags and duration from a single open handle: lofty reads the
            // tags and symphonia probes the duration from the same `File`, so we
            // open the file once per changed/new file instead of twice.
            match process_file(path, meta.size, meta.mtime) {
                Ok(song) => {
                    pending.push(song);
                    if pending.len() >= BATCH_SIZE {
                        flush_batch(db, &mut pending, &mut on_event)?;
                    }
                }
                Err(_) => stats.files_failed += 1,
            }
        }
    }

    // Flush any remaining pending songs.
    flush_batch(db, &mut pending, &mut on_event)?;

    // Remove rows for files that vanished since the last scan.
    // Anything still in index_by_path was not seen during this scan.
    let mut removed: Vec<i64> = Vec::new();
    for (path, (id, _, _)) in &index_by_path {
        if !Path::new(path).exists() {
            removed.push(*id);
        }
    }
    if !removed.is_empty() {
        db.remove_songs(&removed)?;
        stats.files_removed += removed.len();
    }
    db.prune_orphans()?;

    if let Some(cb) = on_event.as_mut() {
        cb(ScanEvent::Finished);
    }
    Ok(stats)
}

/// Read tags and duration for one file, building a `Song`.
///
/// Opens the file once and reuses the handle for lofty tags and symphonia
/// duration (rewound between the two), instead of opening it twice.
fn process_file(path: &Path, size: i64, mtime: i64) -> anyhow::Result<crate::model::Song> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut file = std::fs::File::open(path)?;
    let file_type = FileType::from_path(path);
    let tags = match file_type {
        Some(ft) => read_tags_from(&mut file, ft)?,
        None => return Err(anyhow::anyhow!("unknown file type: {}", path.display())),
    };
    file.seek(SeekFrom::Start(0))?;
    let duration_ms = probe_duration_ms_from_file(ext, file).unwrap_or(0);
    Ok(song_from_file(
        path,
        tags,
        duration_ms,
        now_secs(),
        mtime,
        size as u64,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Generate a minimal valid WAV file (PCM) with a INFO/ID3-less header so
    /// symphonia can probe its duration; tags are absent, exercising fallback.
    fn write_wav(path: &Path, seconds: u16, sample_rate: u32) {
        let data_len = seconds as u32 * sample_rate * 2; // 16-bit mono
        let mut bytes: Vec<u8> = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(44 + data_len as usize, 0);
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&bytes).unwrap();
    }

    #[test]
    fn scans_and_indexes_wav_files() {
        let dir = std::env::temp_dir().join(format!("bm-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_wav(&dir.join("01 - First Song.wav"), 2, 8000);
        write_wav(&dir.join("02-Second.wav"), 3, 8000);
        std::fs::write(dir.join("cover.jpg"), b"not audio").unwrap();

        let db = Database::in_memory().unwrap();
        let roots = vec![ScanRoot::new(dir.clone())];
        let stats = scan_library(&db, &roots, false, None).unwrap();
        assert_eq!(stats.files_seen, 2);
        assert_eq!(stats.files_new, 2);
        assert_eq!(db.song_count().unwrap(), 2);

        let songs = db.all_songs().unwrap();
        // Title fallback strips the track prefix from the file name.
        assert!(songs.iter().any(|s| s.title == "First Song"));
        assert!(songs.iter().any(|s| s.title == "Second"));
        // Durations probed by symphonia: 2s and 3s.
        let total: u64 = songs.iter().map(|s| s.duration_ms).sum();
        assert!((2000..=6000).contains(&total), "total duration {total}");

        // Second scan: everything unchanged -> all skipped.
        let stats2 = scan_library(&db, &roots, false, None).unwrap();
        assert_eq!(stats2.files_skipped, 2);
        assert_eq!(stats2.files_updated, 0);

        // Force rescan re-reads everything.
        let stats3 = scan_library(&db, &roots, true, None).unwrap();
        assert_eq!(stats3.files_updated, 2);

        // Delete a file: row must be removed on next scan.
        std::fs::remove_file(dir.join("01 - First Song.wav")).unwrap();
        let stats4 = scan_library(&db, &roots, false, None).unwrap();
        assert_eq!(stats4.files_removed, 1);
        assert_eq!(db.song_count().unwrap(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
