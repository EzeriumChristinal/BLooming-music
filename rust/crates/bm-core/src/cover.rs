//! Cover art extraction and caching.
//!
//! Replaces the Coil3 `AudioCoverFetcher` chain with a Rust equivalent:
//! 1. embedded picture inside the audio file (ID3 APIC / Vorbis picture / MP4 covr),
//! 2. folder art (`cover.jpg`, `folder.jpg`, `album.jpg`, ...),
//! 3. nothing (caller shows a placeholder).
//!
//! Extracted images are written to a cache directory keyed by a hash of
//! (path, mtime, size) so changed files produce fresh art automatically.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use lofty::file::TaggedFileExt;
use lofty::probe::Probe;

/// Candidate folder-art file names, most specific first.
pub const FOLDER_ART_NAMES: &[&str] = &[
    "cover.jpg", "cover.jpeg", "cover.png", "folder.jpg", "folder.jpeg", "folder.png",
    "album.jpg", "album.jpeg", "album.png", "artwork.jpg", "artwork.png", "front.jpg",
];

/// Folder-art file stems matched case-insensitively.
const FOLDER_ART_STEMS: &[&str] = &["cover", "folder", "album", "artwork", "front"];

fn cache_key(path: &Path) -> String {
    // Deterministic FNV-1a 64-bit over (path, size, mtime). DefaultHasher is
    // seeded randomly per process, which made cache keys differ between runs
    // and caused 100% cache misses plus orphaned cache files.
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
    }
    Ok(Some(out))
}

/// Find folder art next to an audio file (or its album directory).
pub fn find_folder_art(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    for name in FOLDER_ART_NAMES {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Case-insensitive fallback for filesystems with mixed-case names.
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| {
                        e.eq_ignore_ascii_case("jpg")
                            || e.eq_ignore_ascii_case("jpeg")
                            || e.eq_ignore_ascii_case("png")
                    })
                    .unwrap_or(false)
            })
            .filter(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| {
                        let stem = s.to_ascii_lowercase();
                        FOLDER_ART_STEMS.contains(&stem.as_str())
                    })
                    .unwrap_or(false)
            })
            .collect();
        candidates.sort();
        if let Some(first) = candidates.into_iter().next() {
            return Some(first);
        }
    }
    None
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
        assert!(find_folder_art(&song).is_none(), "unrelated images must be ignored");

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
