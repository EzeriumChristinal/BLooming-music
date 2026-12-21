//! Independent filesystem library scanner.
//!
//! Replaces the MediaStore-based indexing: walks the configured music roots,
//! reads tags directly from each file, and maintains the SQLite index
//! incrementally (only files whose size/mtime changed are re-read).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use walkdir::WalkDir;

use crate::db::{Database, ScanStats};
use crate::metadata::{is_audio_file, probe_duration_ms, read_tags, song_from_file};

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
    /// Whole scan finished.
    Finished,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn mtime_secs(path: &Path) -> i64 {
    path.metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Scan all roots and update the database index.
///
/// Files whose (size, mtime) match the index are skipped. Rows for files that
/// no longer exist are removed. Tag read failures are counted, not fatal.
pub fn scan_library(
    db: &Database,
    roots: &[ScanRoot],
    force: bool,
    mut on_event: Option<&mut dyn FnMut(ScanEvent)>,
) -> anyhow::Result<ScanStats> {
    let mut stats = ScanStats::default();
    let index = db.scan_index()?;
    // Hash-based lookups keep scanning O(n) instead of O(n²) on large libraries.
    let index_by_path: HashMap<String, (i64, i64, i64)> = index
        .iter()
        .map(|(id, path, size, mtime)| (path.clone(), (*id, *size, *mtime)))
        .collect();
    let mut seen_paths: HashSet<String> = HashSet::with_capacity(index.len());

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
            seen_paths.insert(path_str.clone());
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0) as i64;
            let mtime = mtime_secs(path);

            let known = index_by_path.get(&path_str).copied();

            match known {
                Some((_, known_size, known_mtime)) if !force && known_size == size && known_mtime == mtime => {
                    stats.files_skipped += 1;
                    continue;
                }
                Some((_, _, _)) => stats.files_updated += 1,
                None => stats.files_new += 1,
            }

            match process_file(db, path, size, mtime) {
                Ok(()) => {}
                Err(_) => stats.files_failed += 1,
            }
        }
    }

    // Remove rows for files that vanished since the last scan.
    for (id, path, _, _) in &index {
        if !seen_paths.contains(path) && !Path::new(path).exists() {
            db.remove_song(*id)?;
            stats.files_removed += 1;
        }
    }
    db.prune_orphans()?;

    if let Some(cb) = on_event.as_mut() {
        cb(ScanEvent::Finished);
    }
    Ok(stats)
}

fn process_file(db: &Database, path: &Path, size: i64, mtime: i64) -> anyhow::Result<()> {
    let tags = read_tags(path)?;
    // Duration: prefer symphonia's probe; fall back to 0 (tags rarely carry it).
    let duration_ms = probe_duration_ms(path).unwrap_or(0);
    let song = song_from_file(path, tags, duration_ms, now_secs(), mtime, size as u64);
    db.upsert_song(&song)?;
    Ok(())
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
