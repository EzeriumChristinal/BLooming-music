//! SQLite storage for the library.
//!
//! `songs` holds one row per file; artist/genre relations live in junction
//! tables (multi-artist/multi-genre support). Artist and genre names are
//! UNIQUE COLLATE NOCASE. Incremental scans use `path -> (size, mtime)` to
//! skip unchanged files without re-reading tags.

use std::collections::{HashMap, HashSet};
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
            "\
            CREATE TABLE IF NOT EXISTS songs (\
                id            INTEGER PRIMARY KEY,\
                path          TEXT NOT NULL UNIQUE,\
                title         TEXT NOT NULL,\
                track_number  INTEGER NOT NULL DEFAULT 0,\
                disc_number   INTEGER NOT NULL DEFAULT 0,\
                year          INTEGER NOT NULL DEFAULT 0,\
                size          INTEGER NOT NULL DEFAULT 0,\
                duration_ms   INTEGER NOT NULL DEFAULT 0,\
                date_added    INTEGER NOT NULL DEFAULT 0,\
                date_modified INTEGER NOT NULL DEFAULT 0,\
                album         TEXT NOT NULL DEFAULT 'Unknown Album',\
                album_artist  TEXT,\
                album_id      INTEGER,\
                extension     TEXT NOT NULL DEFAULT '',\
                has_cover     INTEGER NOT NULL DEFAULT 0\
            );\
\
            CREATE TABLE IF NOT EXISTS albums (\
                id    INTEGER PRIMARY KEY,\
                name  TEXT NOT NULL,\
                artist TEXT NOT NULL DEFAULT 'Unknown',\
                year  INTEGER NOT NULL DEFAULT 0,\
                UNIQUE(name COLLATE NOCASE, artist COLLATE NOCASE)\
            );\
\
            CREATE TABLE IF NOT EXISTS artists (\
                id   INTEGER PRIMARY KEY,\
                name TEXT NOT NULL UNIQUE COLLATE NOCASE\
            );\
\
            CREATE TABLE IF NOT EXISTS song_artists (\
                song_id   INTEGER NOT NULL REFERENCES songs(id) ON DELETE CASCADE,\
                artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,\
                position  INTEGER NOT NULL DEFAULT 0,\
                PRIMARY KEY (song_id, artist_id)\
            );\
\
            CREATE TABLE IF NOT EXISTS genres (\
                id   INTEGER PRIMARY KEY,\
                name TEXT NOT NULL UNIQUE COLLATE NOCASE\
            );\
\
            CREATE TABLE IF NOT EXISTS song_genres (\
                song_id  INTEGER NOT NULL REFERENCES songs(id) ON DELETE CASCADE,\
                genre_id INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,\
                position INTEGER NOT NULL DEFAULT 0\
            );\
\
            CREATE INDEX IF NOT EXISTS idx_songs_album ON songs(album_id);\
            CREATE INDEX IF NOT EXISTS idx_song_artists_artist ON song_artists(artist_id);\
            CREATE INDEX IF NOT EXISTS idx_song_genres_genre ON song_genres(genre_id);\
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
    /// Max songs per multi-VALUES upsert statement. SQLite's bound-variable limit
    /// is 32766; each song binds 14 variables (plus per-album/artist/genre relation
    /// vars), so we stay comfortably under the cap. Chunks share one transaction so
    /// the whole batch still commits in a single fsync.
    const UPSERT_CHUNK_SONGS: usize = 64;

    pub fn upsert_songs(&self, songs: &[Song]) -> rusqlite::Result<Vec<i64>> {
        if songs.is_empty() {
            return Ok(Vec::new());
        }

        let tx = self.conn.unchecked_transaction()?;
        let mut ids: Vec<i64> = Vec::with_capacity(songs.len());
        for chunk in songs.chunks(Self::UPSERT_CHUNK_SONGS) {
            ids.extend(self.upsert_chunk(&tx, chunk)?);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Upsert one chunk of songs (bounded by [`UPSERT_CHUNK_SONGS`]) so every
    /// multi-VALUES statement stays below SQLite's variable limit. Runs inside
    /// the caller's transaction; the caller commits.
    fn upsert_chunk(
        &self,
        tx: &rusqlite::Connection,
        songs: &[Song],
    ) -> rusqlite::Result<Vec<i64>> {
        if songs.is_empty() {
            return Ok(Vec::new());
        }

        // 1. Upsert all albums first so we can embed each song's album_id in the
        // songs INSERT below (avoids one UPDATE per song afterwards).
        let mut album_sql = String::from("INSERT INTO albums (name, artist, year)\nVALUES ");
        let mut album_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut album_id_map: HashMap<(String, String), i64> = HashMap::with_capacity(songs.len());
        for (i, song) in songs.iter().enumerate() {
            if i > 0 {
                album_sql.push_str(",\n");
            }
            let artist = song
                .album_artist
                .clone()
                .or_else(|| song.artists.first().cloned())
                .unwrap_or_else(|| "Unknown".to_string());
            album_sql.push_str(&format!("(?{},?{},?{})", i * 3 + 1, i * 3 + 2, i * 3 + 3));
            album_params.push(Box::new(song.album.clone()));
            album_params.push(Box::new(artist.clone()));
            album_params.push(Box::new(song.year));
        }
        album_sql.push_str(
            " ON CONFLICT(name COLLATE NOCASE, artist COLLATE NOCASE) DO UPDATE SET year=excluded.year\n\
             RETURNING id, name, artist",
        );
        {
            let mut album_stmt = tx.prepare(&album_sql)?;
            let album_rows = album_stmt.query_map(
                album_params
                    .iter()
                    .map(|b| b.as_ref())
                    .collect::<Vec<_>>()
                    .as_slice(),
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )?;
            for row in album_rows {
                let (id, name, artist) = row?;
                album_id_map.insert((name, artist), id);
            }
        }

        // 2. Insert all songs in a single multi-VALUES statement, now carrying
        // the resolved album_id directly (no per-song UPDATE needed later).
        let mut song_sql = String::from(
            "INSERT INTO songs (path, title, track_number, disc_number, year, size,\n\
                                 duration_ms, date_added, date_modified, album, album_artist,\n\
                                 album_id, extension, has_cover)\n\
             VALUES ",
        );
        let mut song_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::with_capacity(songs.len() * 14);
        for (i, song) in songs.iter().enumerate() {
            if i > 0 {
                song_sql.push_str(",\n");
            }
            let artist = song
                .album_artist
                .clone()
                .or_else(|| song.artists.first().cloned())
                .unwrap_or_else(|| "Unknown".to_string());
            let album_id = album_id_map[&(song.album.clone(), artist)];
            song_sql.push_str(&format!(
                "(?{},?{},?{},?{},?{},?{},?{},?{},?{},?{},?{},?{},?{},?{})",
                i * 14 + 1,
                i * 14 + 2,
                i * 14 + 3,
                i * 14 + 4,
                i * 14 + 5,
                i * 14 + 6,
                i * 14 + 7,
                i * 14 + 8,
                i * 14 + 9,
                i * 14 + 10,
                i * 14 + 11,
                i * 14 + 12,
                i * 14 + 13,
                i * 14 + 14,
            ));
            song_params.push(Box::new(song.path.to_string_lossy().into_owned()));
            song_params.push(Box::new(song.title.clone()));
            song_params.push(Box::new(song.track_number));
            song_params.push(Box::new(song.disc_number));
            song_params.push(Box::new(song.year));
            song_params.push(Box::new(song.size as i64));
            song_params.push(Box::new(song.duration_ms as i64));
            song_params.push(Box::new(song.date_added));
            song_params.push(Box::new(song.date_modified));
            song_params.push(Box::new(song.album.clone()));
            song_params.push(Box::new(song.album_artist.clone()));
            song_params.push(Box::new(album_id));
            song_params.push(Box::new(song.extension.clone()));
            song_params.push(Box::new(song.has_cover as i64));
        }
        song_sql.push_str(
            " ON CONFLICT(path) DO UPDATE SET\n\
             title=excluded.title, track_number=excluded.track_number,\n\
             disc_number=excluded.disc_number, year=excluded.year, size=excluded.size,\n\
             duration_ms=excluded.duration_ms, date_modified=excluded.date_modified,\n\
             album=excluded.album, album_artist=excluded.album_artist,\n\
             album_id=excluded.album_id, extension=excluded.extension, has_cover=excluded.has_cover\n\
             RETURNING id",
        );
        let mut ids: Vec<i64> = Vec::with_capacity(songs.len());
        {
            let params_slice: Vec<&dyn rusqlite::ToSql> =
                song_params.iter().map(|b| b.as_ref()).collect();
            let mut song_stmt = tx.prepare(&song_sql)?;
            let song_rows =
                song_stmt.query_map(params_slice.as_slice(), |row| row.get::<_, i64>(0))?;
            for row in song_rows {
                ids.push(row?);
            }
        }

        // 3. Upsert all distinct artists in a single statement, then resolve
        // any names that already existed (COLLATE NOCASE may collapse variants
        // such as "Rock"/"rock" into one row, which RETURNING skips).
        let mut artist_sql = String::from("INSERT INTO artists (name)\nVALUES ");
        let mut artist_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut artist_id_map: HashMap<String, i64> = HashMap::new();
        let mut seen_artists: HashSet<String> = HashSet::new();
        let mut artist_counter = 1;
        for song in songs.iter() {
            for artist in song.artists.iter() {
                if !seen_artists.insert(artist.clone()) {
                    continue;
                }
                if artist_counter > 1 {
                    artist_sql.push_str(",\n");
                }
                artist_sql.push_str(&format!("(?{})", artist_counter));
                artist_counter += 1;
                artist_params.push(Box::new(artist.clone()));
            }
        }
        if !artist_params.is_empty() {
            artist_sql.push_str(" ON CONFLICT(name) DO NOTHING RETURNING id, name");
            {
                let mut artist_stmt = tx.prepare(&artist_sql)?;
                let artist_rows = artist_stmt.query_map(
                    artist_params
                        .iter()
                        .map(|b| b.as_ref())
                        .collect::<Vec<_>>()
                        .as_slice(),
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )?;
                for row in artist_rows {
                    let (id, name) = row?;
                    artist_id_map.insert(name, id);
                }
            }
        }
        for name in seen_artists.iter() {
            if artist_id_map.contains_key(name) {
                continue;
            }
            let id: i64 = tx.query_row(
                "SELECT id FROM artists WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |r| r.get(0),
            )?;
            artist_id_map.insert(name.clone(), id);
        }

        // 4. Upsert all distinct genres in a single statement, then resolve
        // any names that already existed (same COLLATE NOCASE collapsing as artists).
        let mut genre_sql = String::from("INSERT INTO genres (name)\nVALUES ");
        let mut genre_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut genre_id_map: HashMap<String, i64> = HashMap::new();
        let mut seen_genres: HashSet<String> = HashSet::new();
        let mut genre_counter = 1;
        for song in songs.iter() {
            for genre in song.genres.iter() {
                if !seen_genres.insert(genre.clone()) {
                    continue;
                }
                if genre_counter > 1 {
                    genre_sql.push_str(",\n");
                }
                genre_sql.push_str(&format!("(?{})", genre_counter));
                genre_counter += 1;
                genre_params.push(Box::new(genre.clone()));
            }
        }
        if !genre_params.is_empty() {
            genre_sql.push_str(" ON CONFLICT(name) DO NOTHING RETURNING id, name");
            {
                let mut genre_stmt = tx.prepare(&genre_sql)?;
                let genre_rows = genre_stmt.query_map(
                    genre_params
                        .iter()
                        .map(|b| b.as_ref())
                        .collect::<Vec<_>>()
                        .as_slice(),
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )?;
                for row in genre_rows {
                    let (id, name) = row?;
                    genre_id_map.insert(name, id);
                }
            }
        }
        for name in seen_genres.iter() {
            if genre_id_map.contains_key(name) {
                continue;
            }
            let id: i64 = tx.query_row(
                "SELECT id FROM genres WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |r| r.get(0),
            )?;
            genre_id_map.insert(name.clone(), id);
        }

        // 5. Delete all song_artist relations for affected songs in one statement.
        let song_id_placeholders: String = ids
            .iter()
            .map(|_| "?".to_string())
            .collect::<Vec<_>>()
            .join(",");
        tx.execute(
            &format!(
                "DELETE FROM song_artists WHERE song_id IN ({})",
                song_id_placeholders
            ),
            ids.iter()
                .map(|id| id as &dyn rusqlite::ToSql)
                .collect::<Vec<_>>()
                .as_slice(),
        )?;

        // 6. Insert all song_artist relations in one statement.
        let mut artist_relation_sql =
            String::from("INSERT INTO song_artists (song_id, artist_id, position)\nVALUES ");
        let mut artist_relation_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut rel_counter = 1;
        for (i, song) in songs.iter().enumerate() {
            let song_id = ids[i];
            for (pos, artist) in song.artists.iter().enumerate() {
                if i > 0 || pos > 0 {
                    artist_relation_sql.push_str(",\n");
                }
                let artist_id = *artist_id_map.get(artist).unwrap();
                artist_relation_sql.push_str(&format!(
                    "(?{},?{},?{})",
                    rel_counter,
                    rel_counter + 1,
                    rel_counter + 2
                ));
                rel_counter += 3;
                artist_relation_params.push(Box::new(song_id));
                artist_relation_params.push(Box::new(artist_id));
                artist_relation_params.push(Box::new(pos as i64));
            }
        }
        if !artist_relation_params.is_empty() {
            tx.execute(
                &artist_relation_sql,
                artist_relation_params
                    .iter()
                    .map(|b| b.as_ref())
                    .collect::<Vec<_>>()
                    .as_slice(),
            )?;
        }

        // 7. Delete all song_genres for affected songs in one statement.
        tx.execute(
            &format!(
                "DELETE FROM song_genres WHERE song_id IN ({})",
                song_id_placeholders
            ),
            ids.iter()
                .map(|id| id as &dyn rusqlite::ToSql)
                .collect::<Vec<_>>()
                .as_slice(),
        )?;

        // 8. Insert all song_genre relations in one statement.
        let mut genre_relation_sql =
            String::from("INSERT INTO song_genres (song_id, genre_id, position)\nVALUES ");
        let mut genre_relation_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let mut genre_counter = 1;
        for (i, song) in songs.iter().enumerate() {
            let song_id = ids[i];
            for (pos, genre) in song.genres.iter().enumerate() {
                if i > 0 || pos > 0 {
                    genre_relation_sql.push_str(",\n");
                }
                let genre_id = *genre_id_map.get(genre).unwrap();
                genre_relation_sql.push_str(&format!(
                    "(?{},?{},?{})",
                    genre_counter,
                    genre_counter + 1,
                    genre_counter + 2
                ));
                genre_counter += 3;
                genre_relation_params.push(Box::new(song_id));
                genre_relation_params.push(Box::new(genre_id));
                genre_relation_params.push(Box::new(pos as i64));
            }
        }
        if !genre_relation_params.is_empty() {
            tx.execute(
                &genre_relation_sql,
                genre_relation_params
                    .iter()
                    .map(|b| b.as_ref())
                    .collect::<Vec<_>>()
                    .as_slice(),
            )?;
        }

        Ok(ids)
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

    /// All stored (path, size, mtime) triples for incremental scanning.
    pub fn scan_index(&self) -> rusqlite::Result<Vec<(i64, String, i64, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, path, size, date_modified FROM songs")?;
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
            "DELETE FROM artists WHERE id NOT IN (SELECT artist_id FROM song_artists);\
             DELETE FROM genres WHERE id NOT IN (SELECT genre_id FROM song_genres);\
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
            let ids: Vec<String> = chunk.iter().map(|s| s.id.to_string()).collect();
            let placeholders = ids.join(",");

            let mut artists: std::collections::HashMap<i64, Vec<String>> = Default::default();
            let mut stmt = self.conn.prepare(&format!(
                "SELECT sa.song_id, a.name FROM song_artists sa \
                 JOIN artists a ON a.id = sa.artist_id \
                 WHERE sa.song_id IN ({placeholders}) ORDER BY sa.song_id, sa.position",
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
                 WHERE sg.song_id IN ({placeholders}) ORDER BY sg.song_id, sg.position",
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

    fn query_songs(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> rusqlite::Result<Vec<Song>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, Self::row_to_song)?;
        let mut songs: Vec<Song> = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        self.load_relations(&mut songs)?;
        Ok(songs)
    }

    pub fn all_songs(&self) -> rusqlite::Result<Vec<Song>> {
        self.query_songs(
            &format!(
                "SELECT {} FROM songs ORDER BY title COLLATE NOCASE",
                Self::SONG_COLS
            ),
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
                &format!(
                    "SELECT {} FROM songs WHERE id IN ({placeholders})",
                    Self::SONG_COLS
                ),
                &params,
            )?;
            // Restore the requested order within this chunk.
            songs.sort_by_key(|s| {
                chunk
                    .iter()
                    .position(|id| *id == s.id)
                    .unwrap_or(usize::MAX)
            });
            out.extend(songs);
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
                "SELECT {} FROM songs WHERE title LIKE ?1 \
                 OR album LIKE ?1 OR path LIKE ?1 \
                 ORDER BY title COLLATE NOCASE",
                Self::SONG_COLS
            ),
            &[&like],
        )
    }

    pub fn albums(&self) -> rusqlite::Result<Vec<Album>> {
        let mut stmt = self.conn.prepare(
            "SELECT al.id, al.name, al.artist, al.year, COUNT(s.id),\n\
                    MAX(CASE WHEN s.has_cover != 0 THEN 1 ELSE 0 END),\n\
                    MIN(s.path)\n\
             FROM albums al LEFT JOIN songs s ON s.album_id = al.id\n\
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
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, COUNT(DISTINCT sa.song_id),\
                    COUNT(DISTINCT s.album_id)\n\
             FROM artists a\n\
             JOIN song_artists sa ON sa.artist_id = a.id\n\
             JOIN songs s ON s.id = sa.song_id\n\
             GROUP BY a.id ORDER BY a.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Artist {
                id: r.get(0)?,
                name: r.get(1)?,
                song_count: r.get::<_, i64>(2)? as usize,
                album_count: r.get::<_, i64>(3)? as usize,
            })
        })?;
        rows.collect()
    }

    /// Artists credited on at least `min_count` songs, computed entirely in SQL
    /// (song_count / album_count included). Avoids loading every song just to
    /// list artists.
    pub fn artists_with_min_songs(&self, min_count: i64) -> rusqlite::Result<Vec<Artist>> {
        let mut stmt = self.conn.prepare(
            "SELECT a.id, a.name, COUNT(DISTINCT sa.song_id),\
                    COUNT(DISTINCT s.album_id)\n\
                 FROM artists a\n\
                 JOIN song_artists sa ON sa.artist_id = a.id\n\
                 JOIN songs s ON s.id = sa.song_id\n\
                 GROUP BY a.id\n\
                 HAVING COUNT(DISTINCT sa.song_id) >= ?1\n\
                 ORDER BY a.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map(params![min_count], |r| {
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
            "SELECT g.id, g.name, COUNT(sg.song_id)\n\
             FROM genres g JOIN song_genres sg ON sg.genre_id = g.id\n\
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

    /// Distinct years with song counts, computed entirely in SQL.
    /// Avoids loading every song into memory just to list release years.
    pub fn years(&self) -> rusqlite::Result<Vec<(i64, i64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT year, COUNT(*) FROM songs WHERE year > 0 GROUP BY year ORDER BY year DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
        rows.collect()
    }

    pub fn song_count(&self) -> rusqlite::Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM songs", [], |r| r.get(0))
    }

    /// Look up an optional single value helper used by JNI layer.
    pub fn artist_name_by_id(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row("SELECT name FROM artists WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()
    }

    /// Look up an artist id by name (COLLATE NOCASE), one row — no full scan.
    pub fn artist_id_by_name(&self, name: &str) -> rusqlite::Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM artists WHERE name = ?1 COLLATE NOCASE",
                params![name],
                |r| r.get(0),
            )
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
