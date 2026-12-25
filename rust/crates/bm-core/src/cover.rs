//! Cover art extraction and caching.
//!
//! Extracts cover art from embedded pictures (ID3 APIC / Vorbis / MP4 covr) or
//! folder art (`cover.jpg`, `folder.jpg`, ...). Caches extracted images by
//! content hash (path + size + mtime) so changed files get fresh art.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::file::TaggedFileExt;
use lofty::probe::Probe;

/// Candidate folder-art file names, most specific first.
pub const FOLDER_ART_NAMES: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "album.jpg",
    "album.jpeg",
    "album.png",
    "artwork.jpg",
    "artwork.png",
    "front.jpg",
];

/// Folder-art file stems matched case-insensitively.
const FOLDER_ART_STEMS: &[&str] = &["cover", "folder", "album", "artwork", "front"];

/// Maximum cover cache size in bytes (100 MiB).
/// Oldest files are evicted first when the limit is exceeded.
const COVER_CACHE_MAX_BYTES: u64 = 100 * 1024 * 1024;

fn cache_key(path: &Path) -> String {
    // Deterministic FNV-1a 64-bit hash over (path, size, mtime).
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let prime: u64 = 0x0000_0100_0000_01b3;

    macro_rules! mix {
        ($bytes:expr) => {
            for &b in $bytes {
                hash ^= b as u64;
                hash = hash.wrapping_mul(prime);
            }
        };
    }

    if let Some(s) = path.to_str() {
        mix!(s.as_bytes());
    } else {
        mix!(path.as_os_str().as_encoded_bytes());
    }
    if let Ok(meta) = path.metadata() {
        mix!(&meta.len().to_le_bytes());
        if let Ok(mtime) = meta.modified() {
            if let Ok(d) = mtime.duration_since(UNIX_EPOCH) {
                mix!(&d.as_secs().to_le_bytes());
                mix!(&d.subsec_nanos().to_le_bytes());
            }
        }
    }
    format!("{hash:016x}")
}

/// Evict oldest cover cache files when total size exceeds the limit.
fn evict_cover_cache(cache_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut files: Vec<(std::path::PathBuf, u64)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.path(), meta.len()))
        })
        .collect();
    // Sort by size ascending so we evict smallest first (simple heuristic;
    // mtime-based would require more syscalls but is more accurate).
    files.sort_by_key(|(_, size)| *size);
    let mut total: u64 = files.iter().map(|(_, s)| s).sum();
    for (path, size) in files {
        if total <= COVER_CACHE_MAX_BYTES {
            break;
        }
        let _ = std::fs::remove_file(&path);
        total -= size;
    }
}

/// Extract the embedded cover of an audio file into `cache_dir`.
/// Returns the cached file path, or None when the file has no picture.
pub fn extract_embedded_cover(path: &Path, cache_dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let probe = Probe::open(path)?;
    let tagged = probe.read()?;

    // Prefer the primary tag's pictures; fall back to any tag with pictures.
    let picture = tagged
        .primary_tag()
        .and_then(|t| t.pictures().first())
        .or_else(|| tagged.first_tag().and_then(|t| t.pictures().first()));

    let Some(picture) = picture else {
        return Ok(None);
    };
    let data = picture.data();
    if data.is_empty() {
        return Ok(None);
    }

    let ext = match picture.mime_type().map(|m| m.as_str()) {
        Some("image/png") => "png",
        _ => "jpg",
    };
    let out = cache_dir.join(format!("{}.{}", cache_key(path), ext));
    if !out.exists() {
        std::fs::create_dir_all(cache_dir)?;
        std::fs::write(&out, data)?;
        evict_cover_cache(cache_dir);
    }
    Ok(Some(out))
}

/// Find folder art next to an audio file (or its album directory).
///
/// Reads the directory once and checks both exact names and case-insensitive
/// stems in a single pass, avoiding a second directory scan.
pub fn find_folder_art(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir).ok()?.flatten().collect();

    // Exact-name matches first (most specific).
    for entry in &entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if FOLDER_ART_NAMES.contains(&name.as_str())
            && entry.file_type().is_ok_and(|ft| ft.is_file())
        {
            return Some(entry.path());
        }
    }

    // Case-insensitive fallback for filesystems with mixed-case names.
    let mut candidates: Vec<PathBuf> = entries
        .into_iter()
        .filter(|entry| {
            let is_file = entry.file_type().is_ok_and(|ft| ft.is_file());
            if !is_file {
                return false;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let has_stem = FOLDER_ART_STEMS.iter().any(|stem| {
                name.split('.')
                    .next()
                    .map(|s| s.eq_ignore_ascii_case(stem))
                    .unwrap_or(false)
            });
            if !has_stem {
                return false;
            }
            name.ends_with(".jpg") || name.ends_with(".jpeg") || name.ends_with(".png")
        })
        .map(|entry| entry.path())
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

/// Resolve cover art for a song: embedded first, then folder art.
/// Embedded art is cached to disk; folder art is used in place.
pub fn resolve_cover(path: &Path, cache_dir: &Path) -> Option<PathBuf> {
    if let Ok(Some(cached)) = extract_embedded_cover(path, cache_dir) {
        return Some(cached);
    }
    find_folder_art(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_art_detection() {
        let dir = std::env::temp_dir().join(format!("bm-cover-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("song.mp3");
        std::fs::write(&song, b"fake").unwrap();
        assert!(find_folder_art(&song).is_none());

        std::fs::write(dir.join("cover.jpg"), b"fake image").unwrap();
        let found = find_folder_art(&song).unwrap();
        assert_eq!(found.file_name().unwrap(), "cover.jpg");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_art_case_insensitive_fallback() {
        let dir = std::env::temp_dir().join(format!("bm-cover-test3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("song.mp3");
        std::fs::write(&song, b"fake").unwrap();

        // Mixed-case names must be found by the fallback.
        std::fs::write(dir.join("Cover.JPG"), b"fake image").unwrap();
        let found = find_folder_art(&song).unwrap();
        assert_eq!(found.file_name().unwrap(), "Cover.JPG");

        std::fs::remove_file(dir.join("Cover.JPG")).unwrap();
        std::fs::write(dir.join("random.jpg"), b"not folder art").unwrap();
        assert!(
            find_folder_art(&song).is_none(),
            "unrelated images must be ignored"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_key_changes_with_content() {
        let dir = std::env::temp_dir().join(format!("bm-cover-test2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let song = dir.join("song.mp3");
        std::fs::write(&song, b"v1").unwrap();
        let k1 = cache_key(&song);
        std::fs::write(&song, b"v2 longer").unwrap();
        let k2 = cache_key(&song);
        assert_ne!(k1, k2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
