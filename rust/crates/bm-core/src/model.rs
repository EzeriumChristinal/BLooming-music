//! Domain models for the Booming Music library.
//!
//! These mirror the Kotlin `Song`/`Album`/`Artist` models but are designed
//! from the ground up for Rust: owned data, no parcels, explicit multi-value
//! fields for artists and genres.

use std::path::PathBuf;

/// A single audio track in the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    /// Stable database id (rowid in the songs table).
    pub id: i64,
    /// Absolute filesystem path of the audio file.
    pub path: PathBuf,
    pub title: String,
    pub track_number: i32,
    pub disc_number: i32,
    pub year: i32,
    pub size: u64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    pub date_added: i64,
    pub date_modified: i64,
    pub album_id: i64,
    pub album: String,
    pub album_artist: Option<String>,
    /// All artists credited on the track, in tag order.
    /// A track with "A & B" as artist yields `["A", "B"]`.
    pub artists: Vec<String>,
    /// All genres credited on the track.
    pub genres: Vec<String>,
    /// Lower-cased file extension without dot, e.g. "mp3", "flac".
    pub extension: String,
    /// Whether the file carries an embedded cover image.
    pub has_cover: bool,
}

impl Song {
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.title.clone())
    }

    /// Primary (first) artist, for labels that show a single name.
    pub fn primary_artist(&self) -> &str {
        self.artists
            .first()
            .map(String::as_str)
            .unwrap_or("Unknown")
    }
}

/// An album grouped by (album name, album artist).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: i64,
    pub name: String,
    pub artist: String,
    pub year: i32,
    pub song_count: usize,
    pub has_cover: bool,
    /// Absolute path of the first track, used to locate folder art.
    pub first_track_path: PathBuf,
}

/// An artist entity. Multi-artist tracks contribute to every credited artist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artist {
    pub id: i64,
    pub name: String,
    pub song_count: usize,
    pub album_count: usize,
}

/// A genre entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Genre {
    pub id: i64,
    pub name: String,
    pub song_count: usize,
}
