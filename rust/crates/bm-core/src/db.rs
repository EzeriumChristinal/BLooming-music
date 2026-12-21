//! SQLite storage for the library.
//!
//! Schema notes:
//! - `songs` holds one row per file; artist and genre relations live in
//!   junction tables so multi-artist / multi-genre tracks are indexed under
//!   every credited name (the upstream roadmap's multi-artist support).
//! - Artist and genre names are UNIQUE ... COLLATE NOCASE so "rock" and
//!   "Rock" cannot become two genres.
//! - Incremental scans are driven by `path -> (size, mtime)`; unchanged
//!   files are skipped without re-reading tags.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::model::{Album, Artist, Genre, Song};

pub struct Database {
    conn: Connection,
}

#[derive(Debug, Default)]
pub struct ScanStats {
    pub files_seen: usize,
    pub files_new: usize,
    pub files_updated: usize,
    pub files_removed: usize,
    pub files_failed: usize,
    pub files_skipped: usize,
}

impl Database {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    pub fn in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS songs (
                id            INTEGER PRIMARY KEY,
                path          TEXT NOT NULL UNIQUE,
                title         TEXT NOT NULL,
                track_number  INTEGER NOT NULL DEFAULT 0,
                disc_number   INTEGER NOT NULL DEFAULT 0,
                year          INTEGER NOT NULL DEFAULT 0,
                size          INTEGER NOT NULL DEFAULT 0,
                duration_ms   INTEGER NOT NULL DEFAULT 0,
                date_added    INTEGER NOT NULL DEFAULT 0,
                date_modified INTEGER NOT NULL DEFAULT 0,
                album         TEXT NOT NULL DEFAULT 'Unknown Album',
                album_artist  TEXT,
                album_id      INTEGER,
                extension     TEXT NOT NULL DEFAULT '',
                has_cover     INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS albums (
                id    INTEGER PRIMARY KEY,
                name  TEXT NOT NULL,
                artist TEXT NOT NULL DEFAULT 'Unknown',
                year  INTEGER NOT NULL DEFAULT 0,
                UNIQUE(name COLLATE NOCASE, artist COLLATE NOCASE)
            );

            CREATE TABLE IF NOT EXISTS artists (
                id   INTEGER PRIMARY KEY,
                name TEXT NOT NULL UNIQUE COLLATE NOCASE
            );

            CREATE TABLE IF NOT EXISTS song_artists (
                song_id   INTEGER NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
                artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
                position  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (song_id, artist_id)
            );

            CREATE TABLE IF NOT EXISTS genres (
                id   INTEGER PRIMARY KEY,
                name TEXT NOT NULL UNIQUE COLLATE NOCASE
            );

            CREATE TABLE IF NOT EXISTS song_genres (
                song_id  INTEGER NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
                genre_id INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
                position INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (song_id, genre_id)
            );

            CREATE INDEX IF NOT EXISTS idx_songs_album ON songs(album_id);
            CREATE INDEX IF NOT EXISTS idx_song_artists_artist ON song_artists(artist_id);
            CREATE INDEX IF NOT EXISTS idx_song_genres_genre ON song_genres(genre_id);
            ",
        )
    }

    // ------------------------------------------------------------------
    // Writes
    // ------------------------------------------------------------------

    /// Insert or update a single song and its artist/genre relations.
    /// Returns the song id. Each call is its own transaction — prefer
    /// [`upsert_songs`] when indexing many tracks at once.
    pub fn upsert_song(&self, song: &Song) -> rusqlite::Result<i64> {
        let mut ids = self.upsert_songs(std::slice::from_ref(song))?;
        Ok(ids.remove(0))
    }

    /// Insert or update many songs and their artist/genre relations in a
    /// **single** transaction.
    ///
    /// Batching amortizes the WAL fsync and is the main win for library
    /// scanning: instead of one transaction (and fsync) per song, thousands of
    /// songs are committed together. Returns the song ids in the same order.
    pub fn upsert_songs(&self, songs: &[Song]) -> rusqlite::Result<Vec<i64>> {
        let tx = self.conn.unchecked_transaction()?;
        let mut ids = Vec::with_capacity(songs.len());
        for song in songs {
            let id = Self::upsert_one_in_tx(&tx, song)?;
            ids.push(id);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Core upsert logic that runs inside an already-open transaction.
    /// Resolves the song id by path (not last_insert_rowid) so ON CONFLICT
    /// updates attach relations to the correct row.
    fn upsert_one_in_tx(tx: &Connection, song: &Song) -> rusqlite::Result<i64> {
        tx.execute(
            "INSERT INTO songs (path, title, track_number, disc_number, year, size,
                                duration_ms, date_added, date_modified, album, album_artist,
                                album_id, extension, has_cover)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(path) DO UPDATE SET
                title=excluded.title, track_number=excluded.track_number,
                disc_number=excluded.disc_number, year=excluded.year, size=excluded.size,
                duration_ms=excluded.duration_ms, date_modified=excluded.date_modified,
                album=excluded.album, album_artist=excluded.album_artist,
                extension=excluded.extension, has_cover=excluded.has_cover",
            params![
                song.path.to_string_lossy(),
                song.title,
                song.track_number,
                song.disc_number,
                song.year,
                song.size as i64,
                song.duration_ms as i64,
                song.date_added,
                song.date_modified,
                song.album,
                song.album_artist,
                song.album_id,
                song.extension,
                song.has_cover as i64,
            ],
        )?;
        // Always resolve the id by path: after an ON CONFLICT DO UPDATE,
        // last_insert_rowid() is stale (it refers to a previous INSERT on this
        // connection), which would attach relations to the wrong song.
        let id: i64 = tx.query_row(
            "SELECT id FROM songs WHERE path = ?1",
            params![song.path.to_string_lossy()],
            |r| r.get(0),
        )?;

        let album_id = Self::upsert_album(tx, song)?;
        tx.execute("UPDATE songs SET album_id = ?1 WHERE id = ?2", params![album_id, id])?;

        tx.execute("DELETE FROM song_artists WHERE song_id = ?1", params![id])?;
        for (pos, artist) in song.artists.iter().enumerate() {
            let artist_id = Self::upsert_named(tx, "artists", artist)?;
            tx.execute(
                "INSERT OR IGNORE INTO song_artists (song_id, artist_id, position) VALUES (?1,?2,?3)",
                params![id, artist_id, pos as i64],
            )?;
        }

        tx.execute("DELETE FROM song_genres WHERE song_id = ?1", params![id])?;
        for (pos, genre) in song.genres.iter().enumerate() {
            let genre_id = Self::upsert_named(tx, "genres", genre)?;
            tx.execute(
                "INSERT OR IGNORE INTO song_genres (song_id, genre_id, position) VALUES (?1,?2,?3)",
                params![id, genre_id, pos as i64],
            )?;
        }

        Ok(id)
    }

    /// Remove a single song. Cascades are handled by foreign keys; call
    /// [`prune_orphans`] afterward to clean up dangling artist/genre rows.
    pub fn remove_song(&self, id: i64) -> rusqlite::Result<()> {
        self.remove_songs(&[id])
    }

    /// Remove many songs in a single transaction.
    pub fn remove_songs(&self, ids: &[i64]) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for id in ids {
            tx.execute("DELETE FROM songs WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn upsert_album(tx: &Connection, song: &Song) -> rusqlite::Result<i64> {
        let artist = song
            .album_artist
            .clone()
            .or_else(|| song.artists.first().cloned())
            .unwrap_or_else(|| "Unknown".to_string());
        tx.query_row(
            "INSERT INTO albums (name, artist, year) VALUES (?1,?2,?3)
             ON CONFLICT(name COLLATE NOCASE, artist COLLATE NOCASE) DO UPDATE SET year=excluded.year
             RETURNING id",
            params![song.album, artist, song.year],
            |r| r.get(0),
        )
    }

    fn upsert_named(tx: &Connection, table: &str, name: &str) -> rusqlite::Result<i64> {
        // Table name is always a compile-time constant at call sites.
        tx.query_row(
            &format!(
                "INSERT INTO {table} (name) VALUES (?1) ON CONFLICT(name) DO NOTHING RETURNING id"
            ),
            params![name],
            |r| r.get(0),
        ).or_else(|_| {
            // The row already existed: fetch its id.
            tx.query_row(
                &format!("SELECT id FROM {table} WHERE name = ?1 COLLATE NOCASE"),
                params![name],
                |r| r.get(0),
            )
        })
    }

    /// All stored (path, size, mtime) triples for incremental scanning.
    pub fn scan_index(&self) -> rusqlite::Result<Vec<(i64, String, i64, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, size, date_modified FROM songs",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        rows.collect()
    }

    /// Orphaned artist/genre/album rows left after song deletions.
    pub fn prune_orphans(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "DELETE FROM artists WHERE id NOT IN (SELECT artist_id FROM song_artists);
             DELETE FROM genres WHERE id NOT IN (SELECT genre_id FROM song_genres);
             DELETE FROM albums WHERE id NOT IN (SELECT album_id FROM songs WHERE album_id IS NOT NULL);",
        )
    }

    // ------------------------------------------------------------------
    // Queries
    // ------------------------------------------------------------------

    fn row_to_song(row: &rusqlite::Row) -> rusqlite::Result<Song> {
        Ok(Song {
            id: row.get(0)?,
            path: PathBuf::from(row.get::<_, String>(1)?),
            title: row.get(2)?,
            track_number: row.get(3)?,
            disc_number: row.get(4)?,
            year: row.get(5)?,
            size: row.get::<_, i64>(6)? as u64,
            duration_ms: row.get::<_, i64>(7)? as u64,
            date_added: row.get(8)?,
            date_modified: row.get(9)?,
            album_id: row.get::<_, Option<i64>>(10)?.unwrap_or(0),
            album: row.get(11)?,
            album_artist: row.get(12)?,
            artists: Vec::new(), // loaded separately
            genres: Vec::new(),
            extension: row.get(13)?,
            has_cover: row.get::<_, i64>(14)? != 0,
        })
    }

    const SONG_COLS: &'static str =
        "id, path, title, track_number, disc_number, year, size, duration_ms, date_added, \
         date_modified, album_id, album, album_artist, extension, has_cover";

    /// Batch-load artist and genre names for all given songs. Issues one
    /// query per relation type per chunk instead of one per song (N+1).
    fn load_relations(&self, songs: &mut [Song]) -> rusqlite::Result<()> {
        const CHUNK: usize = 900; // stay below SQLite's variable limit
        for chunk in songs.chunks_mut(CHUNK) {
            let ids: Vec<String> = chunk
                .iter()
                .map(|s| s.id.to_string())
                .collect();
            let placeholders = ids.join(",");

            let mut artists: std::collections::HashMap<i64, Vec<String>> =
                Default::default();
            let mut stmt = self.conn.prepare(&format!(
                "SELECT sa.song_id, a.name FROM song_artists sa \
                 JOIN artists a ON a.id = sa.artist_id \
                 WHERE sa.song_id IN ({placeholders}) ORDER BY sa.song_id, sa.position"
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (song_id, name) = row?;
                artists.entry(song_id).or_default().push(name);
            }

            let mut genres: std::collections::HashMap<i64, Vec<String>> = Default::default();
            let mut stmt = self.conn.prepare(&format!(
                "SELECT sg.song_id, g.name FROM song_genres sg \
                 JOIN genres g ON g.id = sg.genre_id \
                 WHERE sg.song_id IN ({placeholders}) ORDER BY sg.song_id, sg.position"
            ))?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (song_id, name) = row?;
                genres.entry(song_id).or_default().push(name);
            }

            for song in chunk.iter_mut() {
                song.artists = artists.remove(&song.id).unwrap_or_default();
                song.genres = genres.remove(&song.id).unwrap_or_default();
            }
        }
        Ok(())
    }

    fn query_songs(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<Song>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, Self::row_to_song)?;
        let mut songs: Vec<Song> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        self.load_relations(&mut songs)?;
        Ok(songs)
    }

    pub fn all_songs(&self) -> rusqlite::Result<Vec<Song>> {
        self.query_songs(
            &format!("SELECT {} FROM songs ORDER BY title COLLATE NOCASE", Self::SONG_COLS),
            &[],
        )
    }

    pub fn song_by_path(&self, path: &Path) -> rusqlite::Result<Option<Song>> {
        self.query_songs(
            &format!("SELECT {} FROM songs WHERE path = ?1", Self::SONG_COLS),
            &[&path.to_string_lossy().as_ref()],
        )
        .map(|mut v| v.pop())
    }

    pub fn song_by_id(&self, id: i64) -> rusqlite::Result<Option<Song>> {
        self.query_songs(
            &format!("SELECT {} FROM songs WHERE id = ?1", Self::SONG_COLS),
            &[&id],
        )
        .map(|mut v| v.pop())
    }

    /// Fetch songs by id, preserving the requested order where possible and
    /// skipping ids that are not in the index. Chunked below SQLite's variable
    /// limit.
    pub fn songs_by_ids(&self, ids: &[i64]) -> rusqlite::Result<Vec<Song>> {
        const CHUNK: usize = 900;
        let mut out: Vec<Song> = Vec::new();
        for chunk in ids.chunks(CHUNK) {
            if chunk.is_empty() {
                continue;
            }
            let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let params: Vec<&dyn rusqlite::ToSql> =
                chunk.iter().map(|id| id as &dyn rusqlite::ToSql).collect();
            let mut songs = self.query_songs(
                &format!("SELECT {} FROM songs WHERE id IN ({placeholders})", Self::SONG_COLS),
                &params,
            )?;
            // Restore the requested order within this chunk.
            songs.sort_by_key(|s| {
                chunk
                    .iter()
                    .position(|id| *id == s.id)
                    .unwrap_or(usize::MAX)
            });
            out.append(&mut songs);
        }
        Ok(out)
    }

    pub fn songs_by_artist(&self, artist: &str) -> rusqlite::Result<Vec<Song>> {
        self.query_songs(
            &format!(
                "SELECT {} FROM songs WHERE id IN \
                 (SELECT song_id FROM song_artists WHERE artist_id = \
                  (SELECT id FROM artists WHERE name = ?1 COLLATE NOCASE)) \
                 ORDER BY album_id, track_number",
                Self::SONG_COLS
            ),
            &[&artist],
        )
    }

    pub fn songs_by_genre(&self, genre: &str) -> rusqlite::Result<Vec<Song>> {
        self.query_songs(
            &format!(
                "SELECT {} FROM songs WHERE id IN \
                 (SELECT song_id FROM song_genres WHERE genre_id = \
                  (SELECT id FROM genres WHERE name = ?1 COLLATE NOCASE)) \
                 ORDER BY title COLLATE NOCASE",
                Self::SONG_COLS
            ),
            &[&genre],
        )
    }

    pub fn songs_by_album(&self, album_id: i64) -> rusqlite::Result<Vec<Song>> {
        self.query_songs(
            &format!(
                "SELECT {} FROM songs WHERE album_id = ?1 ORDER BY disc_number, track_number",
                Self::SONG_COLS
            ),
            &[&album_id],
        )
    }

    pub fn search_songs(&self, query: &str) -> rusqlite::Result<Vec<Song>> {
        let like = format!("%{query}%");
        self.query_songs(
            &format!(
                "SELECT {} FROM songs WHERE title LIKE ?1 ESCAPE '\\' \
                 OR album LIKE ?1 ESCAPE '\\' OR path LIKE ?1 ESCAPE '\\' \
                 ORDER BY title COLLATE NOCASE",
                Self::SONG_COLS
            ),
            &[&like],
        )
    }

    pub fn albums(&self) -> rusqlite::Result<Vec<Album>> {
        let mut stmt = self.conn.prepare(
            "SELECT al.id, al.name, al.artist, al.year, COUNT(s.id),
                    MAX(CASE WHEN s.has_cover != 0 THEN 1 ELSE 0 END),
                    MIN(s.path)
             FROM albums al LEFT JOIN songs s ON s.album_id = al.id
             GROUP BY al.id ORDER BY al.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Album {
                id: r.get(0)?,
                name: r.get(1)?,
                artist: r.get(2)?,
                year: r.get(3)?,
                song_count: r.get::<_, i64>(4)? as usize,
                has_cover: r.get::<_, i64>(5)? != 0,
                first_track_path: PathBuf::from(r.get::<_, String>(6)?),
            })
        })?;
        rows.collect()
    }

    pub fn artists(&self) -> rusqlite::Result<Vec<Artist>> {
        self.artists_with_min_songs(0)
    }

    /// Artists that have at least `min_count` indexed songs, with song and
    /// album counts computed in SQL. Replaces loading every song and grouping
    /// client-side (O(n) memory) — now O(1) memory regardless of library size.
    pub fn artists_with_min_songs(&self, min_count: i64) -> rusqlite::Result<Vec<Artist>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, COUNT(DISTINCT sa.song_id),
                    COUNT(DISTINCT s.album_id)
             FROM artists a
             JOIN song_artists sa ON sa.artist_id = a.id
             JOIN songs s ON s.id = sa.song_id
             GROUP BY a.id
             HAVING COUNT(DISTINCT sa.song_id) >= ?1
             ORDER BY a.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([&min_count], |r| {
            Ok(Artist {
                id: r.get(0)?,
                name: r.get(1)?,
                song_count: r.get::<_, i64>(2)? as usize,
                album_count: r.get::<_, i64>(3)? as usize,
            })
        })?;
        rows.collect()
    }

    pub fn genres(&self) -> rusqlite::Result<Vec<Genre>> {
        let mut stmt = self.conn.prepare(
            "SELECT g.id, g.name, COUNT(sg.song_id)
             FROM genres g JOIN song_genres sg ON sg.genre_id = g.id
             GROUP BY g.id ORDER BY g.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Genre {
                id: r.get(0)?,
                name: r.get(1)?,
                song_count: r.get::<_, i64>(2)? as usize,
            })
        })?;
        rows.collect()
    }

    pub fn song_count(&self) -> rusqlite::Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM songs", [], |r| r.get(0))
    }

    /// Look up a optional single value helper used by JNI layer.
    pub fn artist_name_by_id(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row("SELECT name FROM artists WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Song;

    fn sample_song(path: &str, title: &str, artists: &[&str], genres: &[&str]) -> Song {
        Song {
            id: 0,
            path: PathBuf::from(path),
            title: title.to_string(),
            track_number: 1,
            disc_number: 1,
            year: 2024,
            size: 1000,
            duration_ms: 200_000,
            date_added: 1,
            date_modified: 1,
            album_id: 0,
            album: "Test Album".to_string(),
            album_artist: None,
            artists: artists.iter().map(|s| s.to_string()).collect(),
            genres: genres.iter().map(|s| s.to_string()).collect(),
            extension: "mp3".to_string(),
            has_cover: true,
        }
    }

    #[test]
    fn upsert_and_query_roundtrip() {
        let db = Database::in_memory().unwrap();
        let song = sample_song("/music/a.mp3", "Song A", &["A", "B"], &["Rock"]);
        let id = db.upsert_song(&song).unwrap();
        assert!(id > 0);

        let loaded = db.song_by_path(Path::new("/music/a.mp3")).unwrap().unwrap();
        assert_eq!(loaded.title, "Song A");
        assert_eq!(loaded.artists, vec!["A", "B"]);
        assert_eq!(loaded.genres, vec!["Rock"]);
        assert!(loaded.has_cover);
    }

    #[test]
    fn multi_artist_indexing() {
        let db = Database::in_memory().unwrap();
        db.upsert_song(&sample_song("/music/a.mp3", "A", &["A", "B"], &[]))
            .unwrap();
        db.upsert_song(&sample_song("/music/b.mp3", "B", &["B"], &[]))
            .unwrap();

        // Both songs must be indexed under artist B.
        let b_songs = db.songs_by_artist("B").unwrap();
        assert_eq!(b_songs.len(), 2);
        // Artist A only has one.
        assert_eq!(db.songs_by_artist("A").unwrap().len(), 1);
        // Artist listing shows counts.
        let artists = db.artists().unwrap();
        let b = artists.iter().find(|a| a.name == "B").unwrap();
        assert_eq!(b.song_count, 2);
    }

    #[test]
    fn genre_case_insensitive_uniqueness() {
        let db = Database::in_memory().unwrap();
        db.upsert_song(&sample_song("/music/a.mp3", "A", &["A"], &["Rock"]))
            .unwrap();
        db.upsert_song(&sample_song("/music/b.mp3", "B", &["A"], &["rock"]))
            .unwrap();
        let genres = db.genres().unwrap();
        assert_eq!(genres.len(), 1, "rock/Rock must be one genre");
        assert_eq!(db.songs_by_genre("ROCK").unwrap().len(), 2);
    }

    #[test]
    fn update_existing_song_keeps_relations_on_correct_row() {
        // Regression test: after an ON CONFLICT DO UPDATE, last_insert_rowid()
        // is stale and relations used to be attached to the wrong song.
        let db = Database::in_memory().unwrap();
        let id_a = db
            .upsert_song(&sample_song("/music/a.mp3", "A", &["Artist A"], &["Rock"]))
            .unwrap();
        let id_b = db
            .upsert_song(&sample_song("/music/b.mp3", "B", &["Artist B"], &["Jazz"]))
            .unwrap();
        assert_ne!(id_a, id_b);

        // Update song A (same path) with different artists/genres.
        let updated = sample_song("/music/a.mp3", "A", &["Artist A2", "Artist A3"], &["Pop"]);
        let returned = db.upsert_song(&updated).unwrap();
        assert_eq!(returned, id_a, "update must return the existing song id");

        let song_a = db.song_by_path(Path::new("/music/a.mp3")).unwrap().unwrap();
        assert_eq!(song_a.id, id_a);
        assert_eq!(song_a.artists, vec!["Artist A2", "Artist A3"]);
        assert_eq!(song_a.genres, vec!["Pop"]);

        // Song B must be untouched.
        let song_b = db.song_by_path(Path::new("/music/b.mp3")).unwrap().unwrap();
        assert_eq!(song_b.id, id_b);
        assert_eq!(song_b.artists, vec!["Artist B"]);
        assert_eq!(song_b.genres, vec!["Jazz"]);

        // Stale relations from A's old tags are pruned; B's remain.
        db.prune_orphans().unwrap();
        let artists = db.artists().unwrap();
        assert!(artists.iter().any(|a| a.name == "Artist B"));
        assert!(!artists.iter().any(|a| a.name == "Artist A"));
    }

    #[test]
    fn song_by_id_and_songs_by_ids() {
        let db = Database::in_memory().unwrap();
        let id_a = db
            .upsert_song(&sample_song("/music/a.mp3", "A", &["Artist A"], &[]))
            .unwrap();
        let id_b = db
            .upsert_song(&sample_song("/music/b.mp3", "B", &["Artist B"], &[]))
            .unwrap();
        let id_c = db
            .upsert_song(&sample_song("/music/c.mp3", "C", &["Artist C"], &[]))
            .unwrap();

        let found = db.song_by_id(id_b).unwrap().unwrap();
        assert_eq!(found.title, "B");
        assert!(db.song_by_id(999_999).unwrap().is_none());

        // Requested order is preserved; unknown ids are skipped.
        let songs = db.songs_by_ids(&[id_c, 999_999, id_a]).unwrap();
        assert_eq!(songs.len(), 2);
        assert_eq!(songs[0].id, id_c);
        assert_eq!(songs[1].id, id_a);

        assert!(db.songs_by_ids(&[]).unwrap().is_empty());
    }

    #[test]
    fn batch_relation_loading_across_chunks() {
        // More songs than the SQL variable chunk size (900) to exercise the
        // batched load_relations path.
        let db = Database::in_memory().unwrap();
        for i in 0..1000 {
            let song = sample_song(
                &format!("/music/s{i}.mp3"),
                &format!("Song {i}"),
                &["Artist A", "Artist B"],
                &["Rock"],
            );
            db.upsert_song(&song).unwrap();
        }
        let songs = db.all_songs().unwrap();
        assert_eq!(songs.len(), 1000);
        assert!(songs
            .iter()
            .all(|s| s.artists == vec!["Artist A", "Artist B"]));
        assert!(songs.iter().all(|s| s.genres == vec!["Rock"]));
        assert_eq!(db.songs_by_artist("Artist B").unwrap().len(), 1000);
        assert_eq!(db.songs_by_genre("Rock").unwrap().len(), 1000);
    }

    #[test]
    fn remove_song_cascades() {
        let db = Database::in_memory().unwrap();
        let id = db
            .upsert_song(&sample_song("/music/a.mp3", "A", &["A"], &["Rock"]))
            .unwrap();
        db.remove_song(id).unwrap();
        db.prune_orphans().unwrap();
        assert_eq!(db.song_count().unwrap(), 0);
        assert!(db.artists().unwrap().is_empty());
        assert!(db.genres().unwrap().is_empty());
    }
}
