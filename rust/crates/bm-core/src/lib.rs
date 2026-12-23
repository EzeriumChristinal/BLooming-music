//! bm-core: the Rust engine of Booming Music.
//!
//! - `model` — Song/Album/Artist/Genre domain types
//! - `artist` / `genre` — multi-artist splitting and genre normalization
//! - `metadata` — tag reading (lofty) and duration probing (symphonia)
//! - `scanner` — independent filesystem library scanner (no MediaStore)
//! - `db` — SQLite index with multi-artist/multi-genre junction tables
//! - `decode` — symphonia-based decoding to f32 PCM
//! - `cover` — embedded/folder cover art extraction and caching

pub mod artist;
pub mod cover;
pub mod db;
pub mod decode;
pub mod genre;
pub mod metadata;
pub mod model;
pub mod palette;
pub mod queue;
pub mod replaygain;
pub mod scanner;
pub mod shuffle;
pub mod smart_shuffle;
pub mod sort;

pub use db::Database;
pub use model::{Album, Artist, Genre, Song};
pub use scanner::{scan_library, ScanRoot};
