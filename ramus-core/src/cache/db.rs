use std::collections::HashSet;
use std::path::Path;

use parking_lot::Mutex;
use rusqlite::{params, Connection};

use crate::models::{Album, AlbumFilterParams, Track};

pub use super::upsert::{AlbumUpsertRow, ArtistRow, ArtistUpsertRow, TrackUpsertRow};

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct CachedItemInfo {
    pub id: i64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct CachedAlbumInfo {
    pub id: i64,
    pub updated_at: Option<i64>,
    pub first_genre: Option<String>,
    pub first_collection: Option<String>,
    pub art_url: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub artist_count: i64,
    pub album_count: i64,
    pub track_count: i64,
    pub genre_count: i64,
}

/// Album row returned by search queries.
#[derive(Debug, Clone)]
pub struct AlbumSearchRow {
    pub album_source_id: String,
    pub album_title: String,
    pub artist_name: String,
    pub year: Option<i32>,
    pub art_url: Option<String>,
    pub rating: Option<f64>,
    pub is_favourite: bool,
}

/// Track row returned by enriched search queries.
#[derive(Debug, Clone)]
pub struct TrackSearchRow {
    pub id: i64,
    pub track_source_id: String,
    pub track_title: String,
    pub artist_name: String,
    pub album_title: String,
    pub album_source_id: String,
    pub art_url: Option<String>,
    pub track_artist: Option<String>,
    pub user_rating: Option<f64>,
    pub is_favourite: bool,
}

/// Artist row returned as a search candidate, carrying the album count
/// shown in artist result rows.
#[derive(Debug, Clone)]
pub struct ArtistSearchRow {
    pub id: i64,
    pub source_id: String,
    pub name: String,
    pub art_url: Option<String>,
    pub album_count: i64,
}

/// Genre row returned as a search candidate. Only genres actually linked
/// to at least one album are candidates.
#[derive(Debug, Clone)]
pub struct GenreSearchRow {
    pub name: String,
    pub album_count: i64,
}

pub struct CacheDatabase {
    pub(super) conn: Mutex<Connection>,
}

impl CacheDatabase {
    /// Open or create a database at the given path with WAL mode and migrations applied.
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        let conn = Connection::open(path)?;
        Self::configure_and_migrate(conn)
    }

    /// Open an in-memory database. For tests only.
    pub fn open_in_memory() -> Result<Self, CacheError> {
        let conn = Connection::open_in_memory()?;
        Self::configure_and_migrate(conn)
    }

    fn configure_and_migrate(conn: Connection) -> Result<Self, CacheError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        Self::run_migration(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn run_migration(conn: &Connection) -> Result<(), CacheError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS artists (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                sortName TEXT,
                sourceId TEXT NOT NULL UNIQUE,
                artUrl TEXT,
                summary TEXT,
                updatedAt INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_artists_name ON artists(name);

            CREATE TABLE IF NOT EXISTS albums (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                artistId INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
                year INTEGER,
                sourceId TEXT NOT NULL UNIQUE,
                artUrl TEXT,
                updatedAt INTEGER,
                rating DOUBLE,
                studio TEXT,
                ultraBlurColors TEXT,
                vibrantPalette TEXT,
                addedAt INTEGER,
                lastViewedAt INTEGER,
                firstGenre TEXT,
                firstCollection TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_albums_title ON albums(title);
            CREATE INDEX IF NOT EXISTS idx_albums_artistId ON albums(artistId);
            CREATE INDEX IF NOT EXISTS idx_albums_rating ON albums(rating);
            CREATE INDEX IF NOT EXISTS idx_albums_year ON albums(year);

            CREATE TABLE IF NOT EXISTS tracks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                title TEXT NOT NULL,
                albumId INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
                artistId INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
                trackNumber INTEGER,
                discNumber INTEGER,
                durationMs INTEGER,
                sourceId TEXT NOT NULL UNIQUE,
                codec TEXT,
                partKey TEXT,
                updatedAt INTEGER,
                streamId INTEGER,
                userRating DOUBLE,
                bitrate INTEGER,
                trackArtist TEXT,
                fileSizeBytes INTEGER,
                viewCount INTEGER,
                lastViewedAt INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_tracks_albumId ON tracks(albumId);
            CREATE INDEX IF NOT EXISTS idx_tracks_userRating ON tracks(userRating);

            CREATE TABLE IF NOT EXISTS downloads (
                ratingKey TEXT PRIMARY KEY,
                albumRatingKey TEXT NOT NULL,
                filePath TEXT NOT NULL,
                sizeBytes INTEGER NOT NULL,
                codec TEXT NOT NULL,
                downloadedAt INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_downloads_album ON downloads(albumRatingKey);

            CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING FTS5(
                title,
                content='tracks',
                tokenize='unicode61',
                prefix='2,3'
            );

            CREATE TABLE IF NOT EXISTS genres (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE COLLATE NOCASE
            );

            CREATE TABLE IF NOT EXISTS album_genres (
                albumId INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
                genreId INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
                PRIMARY KEY (albumId, genreId)
            );
            CREATE INDEX IF NOT EXISTS idx_album_genres_genreId ON album_genres(genreId);

            CREATE TABLE IF NOT EXISTS collections (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE COLLATE NOCASE
            );

            CREATE TABLE IF NOT EXISTS album_collections (
                albumId INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
                collectionId INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                PRIMARY KEY (albumId, collectionId)
            );
            CREATE INDEX IF NOT EXISTS idx_album_collections_collectionId ON album_collections(collectionId);

            CREATE TABLE IF NOT EXISTS playlists (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sourceId TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                smart INTEGER NOT NULL DEFAULT 0,
                trackCount INTEGER,
                durationMs INTEGER,
                thumb TEXT,
                summary TEXT
            );

            CREATE TABLE IF NOT EXISTS playlist_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                playlistId INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                plexItemId INTEGER,
                trackSourceId TEXT NOT NULL,
                position INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_playlist_items_playlist ON playlist_items(playlistId, position);

            CREATE TABLE IF NOT EXISTS sync_marks (
                libraryKey TEXT PRIMARY KEY,
                changedSince INTEGER NOT NULL
            );",
        )?;

        // Back-compat: add firstGenre to an albums table that predates the
        // column. Pre-existing rows end up NULL, which sync_albums treats as
        // "unknown — trust updatedAt only", so no blanket re-fetch is
        // triggered at migration time.
        let has_first_genre: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'firstGenre'",
            [],
            |r| r.get(0),
        )?;
        if has_first_genre == 0 {
            conn.execute("ALTER TABLE albums ADD COLUMN firstGenre TEXT", [])?;
        }

        let has_first_collection: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'firstCollection'",
            [],
            |r| r.get(0),
        )?;
        if has_first_collection == 0 {
            conn.execute(
                "ALTER TABLE albums ADD COLUMN firstCollection TEXT",
                [],
            )?;
        }

        // vibrantPalette arrived two days after the first schema and only
        // in CREATE TABLE, so a database from that first release still
        // lacked it: every palette read and write failed on that column.
        let has_vibrant_palette: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'vibrantPalette'",
            [],
            |r| r.get(0),
        )?;
        if has_vibrant_palette == 0 {
            conn.execute("ALTER TABLE albums ADD COLUMN vibrantPalette TEXT", [])?;
        }

        let has_file_size: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = 'fileSizeBytes'",
            [],
            |r| r.get(0),
        )?;
        if has_file_size == 0 {
            conn.execute("ALTER TABLE tracks ADD COLUMN fileSizeBytes INTEGER", [])?;
        }

        let has_country: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('artists') WHERE name = 'country'",
            [],
            |r| r.get(0),
        )?;
        if has_country == 0 {
            conn.execute("ALTER TABLE artists ADD COLUMN country TEXT", [])?;
        }

        let has_view_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'viewCount'",
            [],
            |r| r.get(0),
        )?;
        if has_view_count == 0 {
            conn.execute("ALTER TABLE albums ADD COLUMN viewCount INTEGER", [])?;
        }

        let has_art_blur_colors: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'artBlurColors'",
            [],
            |r| r.get(0),
        )?;
        if has_art_blur_colors == 0 {
            conn.execute("ALTER TABLE albums ADD COLUMN artBlurColors TEXT", [])?;
        }

        let has_format: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('albums') WHERE name = 'format'",
            [],
            |r| r.get(0),
        )?;
        if has_format == 0 {
            conn.execute("ALTER TABLE albums ADD COLUMN format TEXT", [])?;
        }

        let has_rating_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = 'ratingCount'",
            [],
            |r| r.get(0),
        )?;
        if has_rating_count == 0 {
            conn.execute("ALTER TABLE tracks ADD COLUMN ratingCount INTEGER", [])?;
        }

        let has_playlist_summary: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('playlists') WHERE name = 'summary'",
            [],
            |r| r.get(0),
        )?;
        if has_playlist_summary == 0 {
            conn.execute("ALTER TABLE playlists ADD COLUMN summary TEXT", [])?;
        }

        // Track-level play state. Both values already arrive on every synced
        // track; before this they were parsed and dropped, leaving "has this
        // been played" answerable only at album granularity.
        let has_track_view_count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('tracks') WHERE name = 'viewCount'",
            [],
            |r| r.get(0),
        )?;
        if has_track_view_count == 0 {
            conn.execute("ALTER TABLE tracks ADD COLUMN viewCount INTEGER", [])?;
            conn.execute("ALTER TABLE tracks ADD COLUMN lastViewedAt INTEGER", [])?;
        }

        Ok(())
    }

    /// Albums matching any of the given genre names, deduplicated.
    /// Chunks the input to stay within SQLite's bind-parameter limit.
    pub fn albums_for_genres(&self, genre_names: &[&str]) -> Result<Vec<Album>, CacheError> {
        if genre_names.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock();

        // SQLite's default SQLITE_MAX_VARIABLE_NUMBER is 999.
        const CHUNK_SIZE: usize = 500;

        if genre_names.len() <= CHUNK_SIZE {
            let mut albums = Self::albums_for_genres_query(&conn, genre_names)?;
            drop(conn);
            self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
            return Ok(albums);
        }

        // Collect into a map keyed by sourceId to dedup across chunks, then
        // sort to match the single-query ordering.
        let mut seen = std::collections::HashSet::new();
        let mut all = Vec::new();
        for chunk in genre_names.chunks(CHUNK_SIZE) {
            for album in Self::albums_for_genres_query(&conn, chunk)? {
                if seen.insert(album.rating_key.clone()) {
                    all.push(album);
                }
            }
        }
        all.sort_by(|a, b| {
            a.artist_name
                .to_lowercase()
                .cmp(&b.artist_name.to_lowercase())
                .then_with(|| a.year.cmp(&b.year))
        });
        drop(conn);
        self.populate_album_genres(&mut all)?;
        self.populate_album_collections(&mut all)?;
        self.populate_album_favourite_tracks(&mut all)?;
        Ok(all)
    }

    fn albums_for_genres_query(
        conn: &rusqlite::Connection,
        genre_names: &[&str],
    ) -> Result<Vec<Album>, CacheError> {
        let placeholders: Vec<String> = (1..=genre_names.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT DISTINCT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             JOIN album_genres ag ON ag.albumId = a.id
             JOIN genres g ON g.id = ag.genreId
             WHERE g.name COLLATE NOCASE IN ({})
             ORDER BY ar.name COLLATE NOCASE, a.year",
            placeholders.join(", ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::types::ToSql> = genre_names
            .iter()
            .map(|s| s as &dyn rusqlite::types::ToSql)
            .collect();
        Self::map_album_rows(&mut stmt, params.as_slice(), conn)
    }

    /// Record that a track was played, without waiting for a sync.
    ///
    /// Play state otherwise only arrives via the sync upsert, and an
    /// incremental sync skips any track whose `updatedAt` is unchanged —
    /// which a play does not bump. Local play state would therefore sit
    /// frozen at the last *full* sync, so a rule filtering on "unplayed"
    /// could never see what the user just listened to. Mirrors the play the
    /// server records from the timeline reports; a later full sync
    /// overwrites this with the authoritative count.
    pub fn mark_track_played(&self, source_id: &str, played_at: i64) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE tracks
                SET viewCount = COALESCE(viewCount, 0) + 1,
                    lastViewedAt = ?2
              WHERE sourceId = ?1",
            params![source_id, played_at],
        )?;
        Ok(())
    }

    /// Every track on an album tagged with any of the given genre names,
    /// deduplicated. Genres are album-level in Plex's model, so this reaches
    /// tracks through their album's tags rather than a track-level one.
    ///
    /// Returns whole albums' worth of tracks on purpose: ranking a track
    /// against its album siblings needs the siblings, even the ones a caller
    /// will later discard.
    pub fn tracks_for_genres(&self, genre_names: &[&str]) -> Result<Vec<Track>, CacheError> {
        if genre_names.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock();

        // SQLite's default SQLITE_MAX_VARIABLE_NUMBER is 999.
        const CHUNK_SIZE: usize = 500;

        // An album carrying two of the requested genres yields its tracks
        // once per chunk it matches, so dedup spans chunks as well as rows.
        let mut seen = std::collections::HashSet::new();
        let mut all = Vec::new();
        for chunk in genre_names.chunks(CHUNK_SIZE) {
            for track in Self::tracks_for_genres_query(&conn, chunk)? {
                if seen.insert(track.rating_key.clone()) {
                    all.push(track);
                }
            }
        }
        Ok(all)
    }

    fn tracks_for_genres_query(
        conn: &rusqlite::Connection,
        genre_names: &[&str],
    ) -> Result<Vec<Track>, CacheError> {
        let placeholders: Vec<String> = (1..=genre_names.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT DISTINCT {TRACK_COLUMNS}
             FROM tracks t
             JOIN albums al ON al.id = t.albumId
             JOIN artists ar ON ar.id = t.artistId
             JOIN album_genres ag ON ag.albumId = al.id
             JOIN genres g ON g.id = ag.genreId
             WHERE g.name COLLATE NOCASE IN ({})
             ORDER BY al.sourceId, t.discNumber, t.trackNumber",
            placeholders.join(", ")
        );
        let mut stmt = conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::types::ToSql> = genre_names
            .iter()
            .map(|s| s as &dyn rusqlite::types::ToSql)
            .collect();
        let tracks = stmt
            .query_map(params.as_slice(), Self::map_track_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(tracks)
    }

    /// Single album by source_id.
    pub fn album_by_source_id(&self, source_id: &str) -> Result<Option<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             WHERE a.sourceId = ?1",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![source_id], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums.pop())
    }

    /// All albums for a given year.
    pub fn albums_for_year(&self, year: i32) -> Result<Vec<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             WHERE a.year = ?1
             ORDER BY ar.name COLLATE NOCASE, a.title COLLATE NOCASE",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![year], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums)
    }

    /// Albums for an artist by artist name.
    pub fn albums_for_artist_name(&self, artist_name: &str) -> Result<Vec<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             WHERE ar.name = ?1 COLLATE NOCASE
             ORDER BY a.year",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![artist_name], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums)
    }

    /// Albums for an artist by artist source_id.
    pub fn albums_for_artist(&self, artist_source_id: &str) -> Result<Vec<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             WHERE ar.sourceId = ?1
             ORDER BY a.year",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![artist_source_id], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums)
    }

    /// Single track by source_id.
    pub fn track_by_source_id(&self, source_id: &str) -> Result<Option<Track>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            &format!(
                "SELECT {TRACK_COLUMNS}
             FROM tracks t
             JOIN albums al ON al.id = t.albumId
             JOIN artists ar ON ar.id = t.artistId
             WHERE t.sourceId = ?1"
            ),
        )?;
        let mut tracks = stmt
            .query_map(params![source_id], Self::map_track_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(tracks.pop())
    }

    /// Tracks for an album by album source_id.
    pub fn tracks_for_album(&self, album_source_id: &str) -> Result<Vec<Track>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            &format!(
                "SELECT {TRACK_COLUMNS}
             FROM tracks t
             JOIN albums al ON al.id = t.albumId
             JOIN artists ar ON ar.id = t.artistId
             WHERE al.sourceId = ?1
             ORDER BY t.discNumber, t.trackNumber"
            ),
        )?;
        let tracks = stmt
            .query_map(params![album_source_id], Self::map_track_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(tracks)
    }

    /// All favourite tracks (userRating >= 10).
    pub fn favourite_tracks(&self) -> Result<Vec<Track>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            &format!(
                "SELECT {TRACK_COLUMNS}
             FROM tracks t
             JOIN albums al ON al.id = t.albumId
             JOIN artists ar ON ar.id = t.artistId
             WHERE t.userRating >= 10.0
             ORDER BY ar.name COLLATE NOCASE, al.year, t.discNumber, t.trackNumber"
            ),
        )?;
        let tracks = stmt
            .query_map(params![], Self::map_track_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(tracks)
    }

    /// All favourite albums (rating >= 10).
    pub fn favourite_albums(&self) -> Result<Vec<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             WHERE a.rating >= 10.0
             ORDER BY ar.name COLLATE NOCASE, a.year",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums)
    }

    /// All albums.
    pub fn all_albums(&self) -> Result<Vec<Album>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             ORDER BY ar.name COLLATE NOCASE, a.year",
        )?;
        let mut albums = Self::map_album_rows(&mut stmt, params![], &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums)
    }

    /// All artists as `(id, name, sourceId, artUrl)` tuples.
    pub fn all_artists(&self) -> Result<Vec<ArtistRow>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, sourceId, artUrl, country FROM artists ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Random album.
    pub fn random_album(&self) -> Result<Option<Album>, CacheError> {
        self.random_album_excluding(&[])
    }

    /// Random album, skipping the most recently suggested ones.
    ///
    /// `recent` is newest-first (the caller's ring buffer). Only as many
    /// entries as `util::exclusion_window` allows are honoured, so this can
    /// never exclude every row and report an empty library for a populated
    /// table.
    pub fn random_album_excluding(&self, recent: &[String]) -> Result<Option<Album>, CacheError> {
        let conn = self.conn.lock();
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))?;
        let keep = crate::util::exclusion_window(recent.len(), total.max(0) as usize);
        let excluded = &recent[..keep];

        let where_clause = if excluded.is_empty() {
            String::new()
        } else {
            let placeholders = (0..excluded.len()).map(|_| "?").collect::<Vec<_>>().join(",");
            format!("WHERE a.sourceId NOT IN ({placeholders})")
        };
        let sql = format!(
            "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                    a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
             FROM albums a
             JOIN artists ar ON ar.id = a.artistId
             {where_clause}
             ORDER BY RANDOM() LIMIT 1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> =
            excluded.iter().map(|s| s as &dyn rusqlite::types::ToSql).collect();
        let mut albums = Self::map_album_rows(&mut stmt, param_refs.as_slice(), &conn)?;
        drop(stmt);
        drop(conn);
        self.populate_album_genres(&mut albums)?;
        self.populate_album_collections(&mut albums)?;
        self.populate_album_favourite_tracks(&mut albums)?;
        Ok(albums.pop())
    }

    /// Albums by internal rowid, returning full Album objects.
    /// Map external Plex rating keys to internal album row ids. Lets callers
    /// that work in internal ids (the filter pipeline) apply an exclusion
    /// list expressed in the rating keys the frontend actually holds.
    /// Unknown keys are simply absent from the result.
    pub fn internal_ids_for_source_ids(
        &self,
        source_ids: &[String],
    ) -> Result<HashSet<i64>, CacheError> {
        if source_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let conn = self.conn.lock();

        const CHUNK_SIZE: usize = 500;
        let mut out = HashSet::new();
        for chunk in source_ids.chunks(CHUNK_SIZE) {
            let placeholders = (0..chunk.len()).map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!("SELECT id FROM albums WHERE sourceId IN ({placeholders})");
            let mut stmt = conn.prepare(&sql)?;
            let param_refs: Vec<&dyn rusqlite::types::ToSql> =
                chunk.iter().map(|s| s as &dyn rusqlite::types::ToSql).collect();
            let ids = stmt
                .query_map(param_refs.as_slice(), |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            out.extend(ids);
        }
        Ok(out)
    }

    pub fn albums_by_internal_ids(&self, ids: &HashSet<i64>) -> Result<Vec<Album>, CacheError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock();

        const CHUNK_SIZE: usize = 500;
        let id_vec: Vec<i64> = ids.iter().copied().collect();
        let mut all = Vec::new();

        for chunk in id_vec.chunks(CHUNK_SIZE) {
            let placeholders = (0..chunk.len()).map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT a.sourceId, a.title, ar.name, a.year, a.artUrl,
                        a.rating, a.studio, a.addedAt, a.lastViewedAt,
                    a.viewCount, a.format, ar.country
                 FROM albums a
                 JOIN artists ar ON ar.id = a.artistId
                 WHERE a.id IN ({})
                 ORDER BY ar.name COLLATE NOCASE, a.year",
                placeholders
            );
            let mut stmt = conn.prepare(&sql)?;
            let params: Vec<Box<dyn rusqlite::types::ToSql>> =
                chunk.iter().map(|id| Box::new(*id) as Box<dyn rusqlite::types::ToSql>).collect();
            let param_refs: Vec<&dyn rusqlite::types::ToSql> =
                params.iter().map(|p| p.as_ref()).collect();
            let albums = Self::map_album_rows(&mut stmt, param_refs.as_slice(), &conn)?;
            all.extend(albums);
        }

        if id_vec.len() > CHUNK_SIZE {
            all.sort_by(|a, b| {
                a.artist_name
                    .to_lowercase()
                    .cmp(&b.artist_name.to_lowercase())
                    .then_with(|| a.year.cmp(&b.year))
            });
        }
        drop(conn);
        self.populate_album_genres(&mut all)?;
        self.populate_album_collections(&mut all)?;
        self.populate_album_favourite_tracks(&mut all)?;
        Ok(all)
    }

    /// Cache statistics.
    pub fn cache_stats(&self) -> Result<CacheStats, CacheError> {
        let conn = self.conn.lock();
        Ok(CacheStats {
            artist_count: conn
                .query_row("SELECT COUNT(*) FROM artists", [], |r| r.get(0))?,
            album_count: conn
                .query_row("SELECT COUNT(*) FROM albums", [], |r| r.get(0))?,
            track_count: conn
                .query_row("SELECT COUNT(*) FROM tracks", [], |r| r.get(0))?,
            genre_count: conn
                .query_row("SELECT COUNT(*) FROM genres", [], |r| r.get(0))?,
        })
    }

    /// Update album rating. Used by the favourite toggle.
    pub fn update_album_rating(
        &self,
        source_id: &str,
        rating: Option<f64>,
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE albums SET rating = ?1 WHERE sourceId = ?2",
            params![rating, source_id],
        )?;
        Ok(())
    }

    /// Update track rating. Used by the favourite toggle.
    pub fn update_track_rating(
        &self,
        source_id: &str,
        rating: Option<f64>,
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE tracks SET userRating = ?1 WHERE sourceId = ?2",
            params![rating, source_id],
        )?;
        Ok(())
    }

    /// Album IDs matching the SQL-resolvable parts of a filter set: unplayed,
    /// favourite, year range, country (OR), and collection. Genre filtering
    /// requires `GenreMapper` (lives in `ramus-tauri` state) so it's applied
    /// by the command layer on top of this result set, not here.
    pub fn filtered_album_internal_ids(
        &self,
        params: &AlbumFilterParams,
    ) -> Result<HashSet<i64>, CacheError> {
        let conn = self.conn.lock();

        let mut conditions = Vec::new();
        let mut bind_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

        if params.favourite_albums {
            conditions.push("a.rating >= 10.0");
        }
        if params.favourite_tracks {
            // Reuses the idx_tracks_userRating index; EXISTS short-circuits
            // on the first matching track per album.
            conditions.push(
                "EXISTS (SELECT 1 FROM tracks t \
                 WHERE t.albumId = a.id \
                 AND t.userRating IS NOT NULL AND t.userRating >= 10.0)",
            );
        }
        if params.unplayed {
            conditions.push("(a.viewCount IS NULL OR a.viewCount = 0)");
        }
        if let Some(min) = params.year_min {
            bind_values.push(Box::new(min));
            conditions.push("a.year >= ?");
        }
        if let Some(max) = params.year_max {
            bind_values.push(Box::new(max));
            conditions.push("a.year <= ?");
        }
        if params.year_min.is_some() || params.year_max.is_some() {
            conditions.push("a.year IS NOT NULL");
        }

        let need_country_post_filter = !params.countries.is_empty();
        if need_country_post_filter {
            // `country` is selected so it can be tokenised in Rust (the column
            // is comma-joined when an artist has multiple country tags), but
            // require non-null at the SQL boundary to skip uncountried artists.
            conditions.push("ar.country IS NOT NULL AND ar.country != ''");
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };

        let select_clause = if need_country_post_filter {
            "SELECT a.id, ar.country"
        } else {
            "SELECT a.id, NULL"
        };
        let base_sql = format!(
            "{} FROM albums a JOIN artists ar ON ar.id = a.artistId{}",
            select_clause, where_clause
        );

        let mut stmt = conn.prepare(&base_sql)?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> =
            bind_values.iter().map(|b| b.as_ref()).collect();
        let rows = stmt.query_map(param_refs.as_slice(), |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
        })?;

        let mut ids: HashSet<i64> = if need_country_post_filter {
            // Build a lowercased filter set so the per-row token comparison is
            // a hashtable lookup rather than O(N*M) nested string compares.
            let filter_set: HashSet<String> = params
                .countries
                .iter()
                .map(|c| c.trim().to_lowercase())
                .filter(|c| !c.is_empty())
                .collect();
            let mut kept = HashSet::new();
            for row in rows {
                let (id, country) = row?;
                let Some(country) = country else { continue };
                if country
                    .split(',')
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .any(|tok| filter_set.contains(&tok))
                {
                    kept.insert(id);
                }
            }
            kept
        } else {
            rows.map(|r| r.map(|(id, _)| id))
                .collect::<Result<_, _>>()?
        };
        drop(stmt);
        drop(conn);

        if let Some(ref collection) = params.collection {
            let col_ids = self.album_ids_for_collection_names(std::slice::from_ref(collection))?;
            ids.retain(|id| col_ids.contains(id));
        }

        if params.duration_min_ms.is_some() || params.duration_max_ms.is_some() {
            let dur_ids =
                self.album_ids_within_duration(params.duration_min_ms, params.duration_max_ms)?;
            ids.retain(|id| dur_ids.contains(id));
        }

        Ok(ids)
    }

    /// Album IDs whose total runtime (the sum of their tracks' `durationMs`)
    /// falls within the given inclusive millisecond window. At least one bound
    /// must be present; an all-`None` call returns every album with tracks.
    ///
    /// `SUM` skips NULL durations, so an album whose tracks all lack a duration
    /// has a NULL sum and fails the `HAVING` comparison — it's excluded, which
    /// is correct: we can't place an album of unknown length in a window.
    pub fn album_ids_within_duration(
        &self,
        min_ms: Option<i64>,
        max_ms: Option<i64>,
    ) -> Result<HashSet<i64>, CacheError> {
        let conn = self.conn.lock();

        let mut having = Vec::new();
        let mut bind_values: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
        if let Some(min) = min_ms {
            bind_values.push(Box::new(min));
            having.push("SUM(durationMs) >= ?");
        }
        if let Some(max) = max_ms {
            bind_values.push(Box::new(max));
            having.push("SUM(durationMs) <= ?");
        }

        let having_clause = if having.is_empty() {
            "SUM(durationMs) IS NOT NULL".to_string()
        } else {
            having.join(" AND ")
        };
        let sql = format!(
            "SELECT albumId FROM tracks GROUP BY albumId HAVING {}",
            having_clause
        );

        let mut stmt = conn.prepare(&sql)?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> =
            bind_values.iter().map(|b| b.as_ref()).collect();
        let rows = stmt.query_map(param_refs.as_slice(), |row| row.get::<_, i64>(0))?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        Ok(set)
    }

    /// Distinct, individual country tags across all artists. Plex sometimes
    /// hands back a comma-joined string for artists with multiple country
    /// tags (e.g. `"Scotland, United Kingdom"`); the sync stores it as-is,
    /// so we tokenise here before deduping. Sort is case-insensitive
    /// alphabetical.
    pub fn distinct_artist_countries(&self) -> Result<Vec<String>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT country FROM artists
             WHERE country IS NOT NULL AND country != ''",
        )?;
        let raw = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;

        // Dedupe case-insensitively but keep the first cased spelling we see
        // so the UI gets `"Canada"` rather than `"canada"`.
        let mut seen: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for entry in raw {
            for tok in entry.split(',') {
                let trimmed = tok.trim();
                if trimmed.is_empty() {
                    continue;
                }
                seen.entry(trimmed.to_lowercase()).or_insert_with(|| trimmed.to_string());
            }
        }
        let mut names: Vec<String> = seen.into_values().collect();
        names.sort_by_key(|s| s.to_lowercase());
        Ok(names)
    }

    /// Mark `Album.has_favourite_track` for any album in `albums` that has at
    /// least one track with `userRating >= 10.0`. Same batched lookup pattern
    /// as `populate_album_genres` / `populate_album_collections`.
    pub fn populate_album_favourite_tracks(
        &self,
        albums: &mut [Album],
    ) -> Result<(), CacheError> {
        if albums.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock();
        let source_ids: Vec<&str> = albums.iter().map(|a| a.rating_key.as_str()).collect();

        const CHUNK: usize = 500;
        let mut hit: std::collections::HashSet<String> = std::collections::HashSet::new();

        for chunk in source_ids.chunks(CHUNK) {
            let placeholders: Vec<String> = (1..=chunk.len()).map(|i| format!("?{i}")).collect();
            let sql = format!(
                "SELECT DISTINCT a.sourceId
                 FROM tracks t
                 JOIN albums a ON a.id = t.albumId
                 WHERE t.userRating IS NOT NULL AND t.userRating >= 10.0
                   AND a.sourceId IN ({})",
                placeholders.join(", ")
            );
            let mut stmt = conn.prepare(&sql)?;
            let params: Vec<&dyn rusqlite::types::ToSql> =
                chunk.iter().map(|s| s as &dyn rusqlite::types::ToSql).collect();
            let rows = stmt.query_map(params.as_slice(), |row| row.get::<_, String>(0))?;
            for row in rows {
                hit.insert(row?);
            }
        }

        for album in albums.iter_mut() {
            if hit.contains(&album.rating_key) {
                album.has_favourite_track = true;
            }
        }
        Ok(())
    }

    /// `sourceId → tag names` for `albums`, read in chunks of 500 by `select`,
    /// a query of `(a.sourceId, name)` pairs over `albums a` that ends where
    /// its `WHERE a.sourceId IN (…)` clause goes.
    fn album_tag_names(
        &self,
        albums: &[Album],
        select: &str,
    ) -> Result<std::collections::HashMap<String, Vec<String>>, CacheError> {
        let conn = self.conn.lock();
        let source_ids: Vec<&str> = albums.iter().map(|a| a.rating_key.as_str()).collect();

        const CHUNK: usize = 500;
        let mut map: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();

        for chunk in source_ids.chunks(CHUNK) {
            let placeholders: Vec<String> = (1..=chunk.len()).map(|i| format!("?{i}")).collect();
            let sql = format!("{select}\n                 WHERE a.sourceId IN ({})", placeholders.join(", "));
            let mut stmt = conn.prepare(&sql)?;
            let params: Vec<&dyn rusqlite::types::ToSql> =
                chunk.iter().map(|s| s as &dyn rusqlite::types::ToSql).collect();
            let rows = stmt.query_map(params.as_slice(), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (sid, name) = row?;
                map.entry(sid).or_default().push(name);
            }
        }
        Ok(map)
    }

    /// Fill in `Album.genres` for a batch of albums via the `album_genres`
    /// junction. Mirrors `populate_album_collections`. Mutex re-entrancy:
    /// callers must `drop(conn)` before invoking this if they hold the lock.
    pub fn populate_album_genres(&self, albums: &mut [Album]) -> Result<(), CacheError> {
        if albums.is_empty() {
            return Ok(());
        }
        let mut map = self.album_tag_names(
            albums,
            "SELECT a.sourceId, g.name
                 FROM album_genres ag
                 JOIN albums a ON a.id = ag.albumId
                 JOIN genres g ON g.id = ag.genreId",
        )?;
        for album in albums.iter_mut() {
            if let Some(genres) = map.remove(&album.rating_key) {
                album.genres = genres;
            }
        }
        Ok(())
    }

    pub fn populate_album_collections(&self, albums: &mut [Album]) -> Result<(), CacheError> {
        if albums.is_empty() {
            return Ok(());
        }
        let mut map = self.album_tag_names(
            albums,
            "SELECT a.sourceId, c.name
                 FROM album_collections ac
                 JOIN albums a ON a.id = ac.albumId
                 JOIN collections c ON c.id = ac.collectionId",
        )?;
        for album in albums.iter_mut() {
            if let Some(cols) = map.remove(&album.rating_key) {
                album.collections = cols;
            }
        }
        Ok(())
    }

    pub(super) fn map_album_rows(
        stmt: &mut rusqlite::Statement,
        params: impl rusqlite::Params,
        conn: &Connection,
    ) -> Result<Vec<Album>, CacheError> {
        let _ = conn;
        let albums = stmt
            .query_map(params, |row| {
                let rating: Option<f64> = row.get(5)?;
                Ok(Album {
                    rating_key: row.get(0)?,
                    title: row.get(1)?,
                    artist_name: row.get(2)?,
                    year: row.get(3)?,
                    thumb: row.get(4)?,
                    genres: Vec::new(),
                    collections: Vec::new(),
                    is_favourite: rating.map(|r| r >= 10.0).unwrap_or(false),
                    has_favourite_track: false,
                    studio: row.get(6)?,
                    added_at: row.get(7)?,
                    last_viewed_at: row.get(8)?,
                    view_count: row.get(9)?,
                    format: row.get(10)?,
                    artist_country: row.get(11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(albums)
    }

    /// Map a track row selected via [`TRACK_COLUMNS`] into a [`Track`].
    /// Positional, so the two must be edited together.
    pub(super) fn map_track_row(row: &rusqlite::Row) -> rusqlite::Result<Track> {
        let rating: Option<f64> = row.get(11)?;
        Ok(Track {
            rating_key: row.get(0)?,
            title: row.get(1)?,
            artist_name: row.get(2)?,
            track_artist: row.get(3)?,
            album_title: row.get(4)?,
            album_key: row.get(5)?,
            index: row.get(6)?,
            duration: row
                .get::<_, Option<i64>>(7)?
                .map(|ms| ms as f64 / 1000.0)
                .unwrap_or(0.0),
            codec: row.get(8)?,
            part_key: row.get(9)?,
            thumb: row.get(10)?,
            is_favourite: rating.map(|r| r >= 10.0).unwrap_or(false),
            bitrate: row.get(12)?,
            disc_number: row.get(13)?,
            file_size_bytes: row.get(14)?,
            rating_count: row.get(15)?,
            view_count: row.get(16)?,
            last_viewed_at: row.get(17)?,
        })
    }
}

/// The column list every `Track` query selects, in exactly the order
/// [`CacheDatabase::map_track_row`] reads them. Shared because the mapper
/// indexes positionally: six hand-maintained copies of this list would only
/// have to drift once to start silently mapping the wrong column.
///
/// Queries needing extra columns append them, so their own indices start
/// after this list.
pub(super) const TRACK_COLUMNS: &str = "t.sourceId, t.title, ar.name, t.trackArtist,
     al.title, al.sourceId, t.trackNumber, t.durationMs,
     t.codec, t.partKey, al.artUrl, t.userRating, t.bitrate, t.discNumber,
     t.fileSizeBytes, t.ratingCount, t.viewCount, t.lastViewedAt";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::upsert::{AlbumUpsertRow, TrackUpsertRow};
    use crate::models::RangeOp;

    fn setup() -> CacheDatabase {
        CacheDatabase::open_in_memory().unwrap()
    }

    fn seed_artist(db: &CacheDatabase, source_id: &str, name: &str) -> i64 {
        let map = db
            .batch_upsert_artists(&[(
                name.into(),
                None,
                source_id.into(),
                None,
                None,
                None,
                Some(1000),
            )])
            .unwrap();
        *map.get(source_id).unwrap()
    }

    fn seed_album(
        db: &CacheDatabase,
        source_id: &str,
        title: &str,
        artist_id: i64,
        year: Option<i32>,
    ) -> i64 {
        let map = db
            .batch_upsert_albums(&[AlbumUpsertRow {
                title: title.into(),
                artist_id,
                year,
                source_id: source_id.into(),
                art_url: None,
                updated_at: Some(1000),
                added_at: Some(900),
                last_viewed_at: None,
                first_genre: None,
                first_collection: None,
                view_count: None,
            }])
            .unwrap();
        *map.get(source_id).unwrap()
    }

    fn seed_track(
        db: &CacheDatabase,
        source_id: &str,
        title: &str,
        album_id: i64,
        artist_id: i64,
    ) {
        db.batch_upsert_tracks(&[TrackUpsertRow {
            title: title.into(),
            album_id,
            artist_id,
            track_number: Some(1),
            disc_number: Some(1),
            duration_ms: Some(240000),
            source_id: source_id.into(),
            codec: Some("flac".into()),
            part_key: None,
            stream_id: None,
            user_rating: None,
            bitrate: Some(1411),
            track_artist: None,
            updated_at: Some(1000),
            file_size_bytes: None,
            rating_count: None,
            view_count: None,
            last_viewed_at: None,
        }])
        .unwrap();
    }

    #[test]
    fn test_artist_crud() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        assert!(artist_id > 0);

        assert_eq!(db.artist_id("ar1").unwrap(), Some(artist_id));
        assert_eq!(db.artist_id("nonexistent").unwrap(), None);

        let map = db
            .batch_upsert_artists(&[(
                "Radiohead (Updated)".into(),
                None,
                "ar1".into(),
                None,
                None,
                None,
                Some(2000),
            )])
            .unwrap();
        assert_eq!(*map.get("ar1").unwrap(), artist_id);

        let ts = db.all_artist_timestamps().unwrap();
        assert_eq!(ts.get("ar1").unwrap().updated_at, Some(2000));
    }

    #[test]
    fn test_album_crud() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        assert!(album_id > 0);

        assert_eq!(db.album_id("al1").unwrap(), Some(album_id));

        db.update_album_rating("al1", Some(10.0)).unwrap();
        let _ = db
            .batch_upsert_albums(&[AlbumUpsertRow {
                title: "OK Computer (remaster)".into(),
                artist_id,
                year: Some(1997),
                source_id: "al1".into(),
                art_url: None,
                updated_at: Some(2000),
                added_at: Some(900),
                last_viewed_at: None,
                first_genre: None,
                first_collection: None,
                view_count: None,
            }])
            .unwrap();

        let favs = db.favourite_albums().unwrap();
        assert_eq!(favs.len(), 1);
        assert_eq!(favs[0].title, "OK Computer (remaster)");
    }

    #[test]
    fn test_track_crud() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_track(&db, "tr1", "Paranoid Android", album_id, artist_id);

        let tracks = db.tracks_for_album("al1").unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Paranoid Android");
        assert_eq!(tracks[0].codec, Some("flac".into()));
        assert_eq!(tracks[0].duration, 240.0);
    }

    #[test]
    fn test_multiple_genres_per_album() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        let rock_id = db.upsert_genre("Rock").unwrap();
        let alt_id = db.upsert_genre("Alternative Rock").unwrap();
        db.link_album_genre(album_id, rock_id).unwrap();
        db.link_album_genre(album_id, alt_id).unwrap();

        let genres = db.album_genres("al1").unwrap();
        assert_eq!(genres.len(), 2);
        assert!(genres.contains(&"Alternative Rock".into()));
        assert!(genres.contains(&"Rock".into()));
    }

    #[test]
    fn test_genre_upsert_case_insensitivity() {
        let db = setup();
        let id1 = db.upsert_genre("Rock").unwrap();
        let id2 = db.upsert_genre("rock").unwrap();
        let id3 = db.upsert_genre("ROCK").unwrap();
        assert_eq!(id1, id2);
        assert_eq!(id2, id3);
    }

    #[test]
    fn test_batch_operations() {
        let db = setup();

        let mut artist_items = Vec::new();
        for i in 0..600 {
            artist_items.push((
                format!("Artist {}", i),
                None,
                format!("ar{}", i),
                None,
                None,
                None,
                Some(1000i64),
            ));
        }
        let artist_map = db.batch_upsert_artists(&artist_items).unwrap();
        assert_eq!(artist_map.len(), 600);

        let first_artist_id = *artist_map.get("ar0").unwrap();
        let mut album_items = Vec::new();
        for i in 0..600 {
            album_items.push(AlbumUpsertRow {
                title: format!("Album {}", i),
                artist_id: first_artist_id,
                year: Some(2000 + (i % 20)),
                source_id: format!("al{}", i),
                art_url: None,
                updated_at: Some(1000),
                added_at: None,
                last_viewed_at: None,
                first_genre: None,
                first_collection: None,
                view_count: None,
            });
        }
        let album_map = db.batch_upsert_albums(&album_items).unwrap();
        assert_eq!(album_map.len(), 600);

        let stats = db.cache_stats().unwrap();
        assert_eq!(stats.artist_count, 600);
        assert_eq!(stats.album_count, 600);
    }

    #[test]
    fn test_timestamp_queries() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_track(&db, "tr1", "Paranoid Android", album_id, artist_id);

        let artist_ts = db.all_artist_timestamps().unwrap();
        assert_eq!(artist_ts.len(), 1);
        assert_eq!(artist_ts.get("ar1").unwrap().updated_at, Some(1000));

        let album_ts = db.all_album_timestamps().unwrap();
        assert_eq!(album_ts.len(), 1);
        assert_eq!(album_ts.get("al1").unwrap().updated_at, Some(1000));

        let track_ts = db.all_track_timestamps().unwrap();
        assert_eq!(track_ts.len(), 1);
        assert_eq!(track_ts.get("tr1").unwrap().updated_at, Some(1000));
    }

    #[test]
    fn test_fts5_prefix_search() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_track(&db, "tr1", "Paranoid Android", album_id, artist_id);
        seed_track(&db, "tr2", "Karma Police", album_id, artist_id);

        let results = db.search_tracks_fts("par").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Paranoid Android");
    }

    #[test]
    fn test_album_year_range_filters() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_album(&db, "al2", "Kid A", artist_id, Some(2000));
        seed_album(&db, "al3", "In Rainbows", artist_id, Some(2007));
        seed_album(&db, "al4", "No Year Album", artist_id, None);

        let r = db.albums_by_year_range(RangeOp::Equal, 1997).unwrap();
        assert_eq!(r.len(), 1);
        let r = db.albums_by_year_range(RangeOp::GreaterThan, 1997).unwrap();
        assert_eq!(r.len(), 2);
        let r = db.albums_by_year_range(RangeOp::LessThan, 2007).unwrap();
        assert_eq!(r.len(), 2);
        let r = db.albums_by_year_range(RangeOp::GreaterOrEqual, 2000).unwrap();
        assert_eq!(r.len(), 2);
        let r = db.albums_by_year_range(RangeOp::LessOrEqual, 2000).unwrap();
        assert_eq!(r.len(), 2);
        let r = db.albums_by_year_range(RangeOp::GreaterThan, 2010).unwrap();
        assert!(r.is_empty());
        let r = db.albums_by_year_range(RangeOp::GreaterOrEqual, 1990).unwrap();
        assert_eq!(r.len(), 3);
        let r = db.albums_by_year_range(RangeOp::Equal, 2000).unwrap();
        assert_eq!(r.len(), 1);
        let r = db.albums_by_year_range(RangeOp::LessThan, 1990).unwrap();
        assert!(r.is_empty());
        let r = db.albums_by_year_range(RangeOp::GreaterThan, 2007).unwrap();
        assert!(r.is_empty());
        let r = db.albums_by_year_range(RangeOp::Equal, 1999).unwrap();
        assert!(r.is_empty());
    }

    #[test]
    fn test_tracks_for_genres_returns_whole_albums() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let ok = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        let other = seed_album(&db, "al2", "Unrelated", artist_id, Some(2001));
        seed_track(&db, "tr1", "Airbag", ok, artist_id);
        seed_track(&db, "tr2", "Karma Police", ok, artist_id);
        seed_track(&db, "tr3", "Elsewhere", other, artist_id);

        let rock = db.upsert_genre("Rock").unwrap();
        let jazz = db.upsert_genre("Jazz").unwrap();
        db.set_album_genres(ok, &[rock]).unwrap();
        db.set_album_genres(other, &[jazz]).unwrap();

        let tracks = db.tracks_for_genres(&["Rock"]).unwrap();
        let mut keys: Vec<&str> = tracks.iter().map(|t| t.rating_key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["tr1", "tr2"]);
    }

    #[test]
    fn test_tracks_for_genres_matches_case_insensitively() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Band");
        let album_id = seed_album(&db, "al1", "Record", artist_id, Some(2010));
        seed_track(&db, "tr1", "Song", album_id, artist_id);
        let g = db.upsert_genre("Post-Hardcore").unwrap();
        db.set_album_genres(album_id, &[g]).unwrap();

        // The genre tree hands back lowercased names, so the query must not
        // depend on the tag's stored casing.
        assert_eq!(db.tracks_for_genres(&["post-hardcore"]).unwrap().len(), 1);
    }

    #[test]
    fn test_tracks_for_genres_yields_each_track_once_across_matching_genres() {
        // An album tagged with two of the requested genres would otherwise
        // contribute its tracks twice, inflating a mix with duplicates.
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Band");
        let album_id = seed_album(&db, "al1", "Record", artist_id, Some(2010));
        seed_track(&db, "tr1", "Song", album_id, artist_id);

        let emo = db.upsert_genre("Emo").unwrap();
        let screamo = db.upsert_genre("Screamo").unwrap();
        db.set_album_genres(album_id, &[emo, screamo]).unwrap();

        let tracks = db.tracks_for_genres(&["Emo", "Screamo"]).unwrap();
        assert_eq!(tracks.len(), 1);
    }

    #[test]
    fn test_tracks_for_genres_is_empty_for_no_genres() {
        let db = setup();
        assert!(db.tracks_for_genres(&[]).unwrap().is_empty());
    }

    #[test]
    fn test_mark_track_played_updates_local_state_without_a_sync() {
        // Play state otherwise only lands via the sync upsert, and an
        // incremental sync skips tracks whose updatedAt hasn't moved — which
        // a play doesn't change. Without this, "unplayed" rules can never see
        // what was just listened to.
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Band");
        let album_id = seed_album(&db, "al1", "Record", artist_id, Some(2010));
        seed_track(&db, "tr1", "Song", album_id, artist_id);

        let before = db.track_by_source_id("tr1").unwrap().unwrap();
        assert!(before.is_unplayed());

        db.mark_track_played("tr1", 1_700_000_000).unwrap();
        let after = db.track_by_source_id("tr1").unwrap().unwrap();
        assert_eq!(after.view_count, Some(1));
        assert_eq!(after.last_viewed_at, Some(1_700_000_000));
        assert!(!after.is_unplayed());

        // Repeat plays accumulate rather than overwrite.
        db.mark_track_played("tr1", 1_700_000_100).unwrap();
        assert_eq!(
            db.track_by_source_id("tr1").unwrap().unwrap().view_count,
            Some(2)
        );
    }

    #[test]
    fn test_mark_track_played_is_a_no_op_for_an_unknown_track() {
        let db = setup();
        assert!(db.mark_track_played("nope", 1).is_ok());
    }

    #[test]
    fn test_track_play_state_survives_a_round_trip() {
        // The mix's unplayed rule reads these columns; a sync that dropped
        // them would silently make every track look unplayed.
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Band");
        let album_id = seed_album(&db, "al1", "Record", artist_id, Some(2010));
        db.batch_upsert_tracks(&[TrackUpsertRow {
            title: "Song".into(),
            album_id,
            artist_id,
            track_number: Some(1),
            disc_number: Some(1),
            duration_ms: Some(240000),
            source_id: "tr1".into(),
            codec: Some("flac".into()),
            part_key: None,
            stream_id: None,
            user_rating: None,
            bitrate: Some(1411),
            track_artist: None,
            updated_at: Some(1000),
            file_size_bytes: None,
            rating_count: Some(4200),
            view_count: Some(3),
            last_viewed_at: Some(1700000000),
        }])
        .unwrap();

        let track = db.track_by_source_id("tr1").unwrap().unwrap();
        assert_eq!(track.rating_count, Some(4200));
        assert_eq!(track.view_count, Some(3));
        assert_eq!(track.last_viewed_at, Some(1700000000));
        assert!(!track.is_unplayed());
    }

    #[test]
    fn test_set_album_genres_replaces() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        let rock_id = db.upsert_genre("Rock").unwrap();
        let alt_id = db.upsert_genre("Alternative").unwrap();
        let elec_id = db.upsert_genre("Electronic").unwrap();

        db.set_album_genres(album_id, &[rock_id, alt_id]).unwrap();
        let g = db.album_genres("al1").unwrap();
        assert_eq!(g.len(), 2);

        db.set_album_genres(album_id, &[elec_id]).unwrap();
        let g = db.album_genres("al1").unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0], "Electronic");
    }

    #[test]
    fn test_genre_album_sets() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let al1 = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        let al2 = seed_album(&db, "al2", "Kid A", artist_id, Some(2000));

        let rock_id = db.upsert_genre("Rock").unwrap();
        let elec_id = db.upsert_genre("Electronic").unwrap();

        db.link_album_genre(al1, rock_id).unwrap();
        db.link_album_genre(al2, rock_id).unwrap();
        db.link_album_genre(al2, elec_id).unwrap();

        let sets = db.genre_album_sets().unwrap();
        assert_eq!(sets.get("Rock").unwrap().len(), 2);
        assert_eq!(sets.get("Electronic").unwrap().len(), 1);
    }

    #[test]
    fn test_search_albums_by_title() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_album(&db, "al2", "Kid A", artist_id, Some(2000));

        let results = db.search_albums_by_title("computer").unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "OK Computer");

        let results = db.search_albums_by_title("nonexistent").unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_update_deep_metadata() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        db.update_album_deep_metadata(
            album_id,
            &["Rock".into()],
            &[],
            Some(8.0),
            Some("Parlophone"),
            Some(r##"{"topLeft":"#fff"}"##),
            None,
        )
        .unwrap();

        let albums = db.all_albums().unwrap();
        assert_eq!(albums[0].studio, Some("Parlophone".into()));

        let genres = db.album_genres("al1").unwrap();
        assert_eq!(genres, vec!["Rock"]);
    }

    #[test]
    fn test_deep_metadata_preserves_existing_with_coalesce() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        db.update_album_deep_metadata(
            album_id,
            &["Rock".into()],
            &[],
            Some(8.0),
            Some("Parlophone"),
            None,
            None,
        )
        .unwrap();

        // Updating with None studio must preserve "Parlophone" via COALESCE.
        db.update_album_deep_metadata(
            album_id,
            &["Rock".into()],
            &[],
            None,
            None,
            None,
            None,
        )
        .unwrap();

        let albums = db.all_albums().unwrap();
        assert_eq!(albums[0].studio, Some("Parlophone".into()));
    }

    #[test]
    fn test_collection_crud() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        let sleep_id = db.upsert_collection("Sleep").unwrap();
        let gym_id = db.upsert_collection("Gym Music").unwrap();
        db.link_album_collection(album_id, sleep_id).unwrap();
        db.link_album_collection(album_id, gym_id).unwrap();

        let cols = db.album_collections("al1").unwrap();
        assert_eq!(cols.len(), 2);
        assert!(cols.contains(&"Sleep".into()));
        assert!(cols.contains(&"Gym Music".into()));
    }

    #[test]
    fn test_add_album_to_collection_by_source_id() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        // Creates the collection row and the link.
        assert!(db.add_album_to_collection("al1", "Late Night").unwrap());
        assert_eq!(db.album_collections("al1").unwrap(), vec!["Late Night"]);

        // Re-adding (any case) is a no-op, not an error or a duplicate.
        assert!(db.add_album_to_collection("al1", "late night").unwrap());
        assert_eq!(db.album_collections("al1").unwrap(), vec!["Late Night"]);

        // Unknown album reports false and creates nothing.
        assert!(!db.add_album_to_collection("missing", "Gym").unwrap());
        assert!(!db.all_collection_names().unwrap().contains(&"Gym".into()));
    }

    #[test]
    fn test_remove_album_from_collection_by_source_id() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        seed_album(&db, "al2", "Kid A", artist_id, Some(2000));
        db.add_album_to_collection("al1", "Late Night").unwrap();
        db.add_album_to_collection("al2", "Late Night").unwrap();

        // Case-insensitive removal drops only the one link.
        assert!(db.remove_album_from_collection("al1", "late night").unwrap());
        assert!(db.album_collections("al1").unwrap().is_empty());
        assert_eq!(db.album_collections("al2").unwrap(), vec!["Late Night"]);

        // Not a member (any more) → false.
        assert!(!db.remove_album_from_collection("al1", "Late Night").unwrap());

        // Removing the last member drops the orphaned collection row.
        assert!(db.remove_album_from_collection("al2", "Late Night").unwrap());
        assert!(db.all_collection_names().unwrap().is_empty());
    }

    #[test]
    fn test_collection_upsert_case_insensitivity() {
        let db = setup();
        let id1 = db.upsert_collection("Sleep").unwrap();
        let id2 = db.upsert_collection("sleep").unwrap();
        let id3 = db.upsert_collection("SLEEP").unwrap();
        assert_eq!(id1, id2);
        assert_eq!(id2, id3);
    }

    #[test]
    fn test_set_album_collections_replaces() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        let sleep_id = db.upsert_collection("Sleep").unwrap();
        let gym_id = db.upsert_collection("Gym").unwrap();
        let chill_id = db.upsert_collection("Chill").unwrap();

        db.set_album_collections(album_id, &[sleep_id, gym_id]).unwrap();
        let c = db.album_collections("al1").unwrap();
        assert_eq!(c.len(), 2);

        db.set_album_collections(album_id, &[chill_id]).unwrap();
        let c = db.album_collections("al1").unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0], "Chill");
    }

    #[test]
    fn test_album_ids_for_collection_names() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let al1 = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));
        let al2 = seed_album(&db, "al2", "Kid A", artist_id, Some(2000));

        let sleep_id = db.upsert_collection("Sleep").unwrap();
        db.link_album_collection(al1, sleep_id).unwrap();
        db.link_album_collection(al2, sleep_id).unwrap();

        let ids = db.album_ids_for_collection_names(&["Sleep".into()]).unwrap();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&al1));
        assert!(ids.contains(&al2));
    }

    #[test]
    fn test_deep_metadata_with_collections() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        let album_id = seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        db.update_album_deep_metadata(
            album_id,
            &["Rock".into()],
            &["Sleep".into(), "Chill".into()],
            Some(8.0),
            Some("Parlophone"),
            None,
            None,
        )
        .unwrap();

        let cols = db.album_collections("al1").unwrap();
        assert_eq!(cols.len(), 2);
        assert!(cols.contains(&"Sleep".into()));
        assert!(cols.contains(&"Chill".into()));

        // Deep metadata replaces collections
        db.update_album_deep_metadata(
            album_id,
            &["Rock".into()],
            &["Focus".into()],
            None,
            None,
            None,
            None,
        )
        .unwrap();

        let cols = db.album_collections("al1").unwrap();
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0], "Focus");
    }

    #[test]
    fn test_random_album() {
        let db = setup();
        assert!(db.random_album().unwrap().is_none());

        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist_id, Some(1997));

        let album = db.random_album().unwrap();
        assert!(album.is_some());
        assert_eq!(album.unwrap().title, "OK Computer");
    }

    #[test]
    fn test_random_album_excluding_skips_recent_and_never_starves() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        for (sid, title) in [("al1", "Kid A"), ("al2", "Amnesiac"), ("al3", "In Rainbows")] {
            seed_album(&db, sid, title, artist_id, Some(2000));
        }

        // A single exclusion fits the window (3 / 2 = 1) and is honoured.
        for _ in 0..25 {
            let picked = db.random_album_excluding(&["al1".to_string()]).unwrap().unwrap();
            assert_ne!(picked.rating_key, "al1", "excluded album was still drawn");
        }

        // An oversized history is trimmed rather than excluding everything:
        // the draw must still return an album, never None.
        let all: Vec<String> = vec!["al1".into(), "al2".into(), "al3".into()];
        for _ in 0..25 {
            let picked = db.random_album_excluding(&all).unwrap();
            assert!(picked.is_some(), "trimming failed — excluded the whole pool");
            // Only the newest entry fits the window, so al1 stays out.
            assert_ne!(picked.unwrap().rating_key, "al1");
        }

        // Unknown keys are harmless.
        assert!(db.random_album_excluding(&["nope".to_string()]).unwrap().is_some());
    }

    #[test]
    fn test_internal_ids_for_source_ids_maps_and_ignores_unknown() {
        let db = setup();
        let artist_id = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "Kid A", artist_id, Some(2000));
        seed_album(&db, "al2", "Amnesiac", artist_id, Some(2001));

        assert!(db.internal_ids_for_source_ids(&[]).unwrap().is_empty());
        let ids = db
            .internal_ids_for_source_ids(&["al1".to_string(), "ghost".to_string()])
            .unwrap();
        assert_eq!(ids.len(), 1, "unknown rating keys must be dropped silently");

        let both = db
            .internal_ids_for_source_ids(&["al1".to_string(), "al2".to_string()])
            .unwrap();
        assert_eq!(both.len(), 2);
    }

    fn seed_artist_with_country(
        db: &CacheDatabase,
        source_id: &str,
        name: &str,
        country: &str,
    ) -> i64 {
        let map = db
            .batch_upsert_artists(&[(
                name.into(),
                None,
                source_id.into(),
                None,
                None,
                Some(country.into()),
                Some(1000),
            )])
            .unwrap();
        *map.get(source_id).unwrap()
    }

    #[test]
    fn test_filter_countries_single_chip() {
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        let uk = seed_artist_with_country(&db, "ar2", "Radiohead", "United Kingdom");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));
        seed_album(&db, "al2", "OK Computer", uk, Some(1997));

        let params = AlbumFilterParams {
            countries: vec!["Canada".into()],
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        let title: Vec<String> = db
            .albums_by_internal_ids(&ids)
            .unwrap()
            .into_iter()
            .map(|a| a.title)
            .collect();
        assert_eq!(title, vec!["Funeral".to_string()]);
    }

    #[test]
    fn test_filter_countries_or_semantics() {
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        let uk = seed_artist_with_country(&db, "ar2", "Radiohead", "United Kingdom");
        let us = seed_artist_with_country(&db, "ar3", "The Strokes", "United States");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));
        seed_album(&db, "al2", "OK Computer", uk, Some(1997));
        seed_album(&db, "al3", "Is This It", us, Some(2001));

        let params = AlbumFilterParams {
            countries: vec!["Canada".into(), "United Kingdom".into()],
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        let mut titles: Vec<String> = db
            .albums_by_internal_ids(&ids)
            .unwrap()
            .into_iter()
            .map(|a| a.title)
            .collect();
        titles.sort();
        assert_eq!(titles, vec!["Funeral".to_string(), "OK Computer".to_string()]);
    }

    #[test]
    fn test_filter_countries_handles_comma_joined() {
        let db = setup();
        // Plex sometimes hands us multiple country tags per artist; the sync
        // joins them with ", ". A chip for any one of them should still match.
        let scot = seed_artist_with_country(&db, "ar1", "Mogwai", "Scotland, United Kingdom");
        seed_album(&db, "al1", "Hardcore Will Never Die", scot, Some(2011));

        let scotland_only = AlbumFilterParams {
            countries: vec!["Scotland".into()],
            ..Default::default()
        };
        assert_eq!(db.filtered_album_internal_ids(&scotland_only).unwrap().len(), 1);

        let uk_only = AlbumFilterParams {
            countries: vec!["United Kingdom".into()],
            ..Default::default()
        };
        assert_eq!(db.filtered_album_internal_ids(&uk_only).unwrap().len(), 1);

        let ireland_only = AlbumFilterParams {
            countries: vec!["Ireland".into()],
            ..Default::default()
        };
        assert!(db.filtered_album_internal_ids(&ireland_only).unwrap().is_empty());
    }

    #[test]
    fn test_filter_countries_case_insensitive() {
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));

        let params = AlbumFilterParams {
            countries: vec!["canada".into()],
            ..Default::default()
        };
        assert_eq!(db.filtered_album_internal_ids(&params).unwrap().len(), 1);
    }

    #[test]
    fn test_filter_empty_countries_returns_all() {
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        let uk = seed_artist_with_country(&db, "ar2", "Radiohead", "United Kingdom");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));
        seed_album(&db, "al2", "OK Computer", uk, Some(1997));

        let params = AlbumFilterParams::default();
        assert_eq!(db.filtered_album_internal_ids(&params).unwrap().len(), 2);
    }

    #[test]
    fn test_filter_skips_uncountried_when_country_chips_set() {
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        // Artist with no country tag — should be excluded once any country chip is set.
        let unknown = seed_artist(&db, "ar2", "Mystery Artist");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));
        seed_album(&db, "al2", "Untitled", unknown, Some(2010));

        let params = AlbumFilterParams {
            countries: vec!["Canada".into()],
            ..Default::default()
        };
        assert_eq!(db.filtered_album_internal_ids(&params).unwrap().len(), 1);
    }

    #[test]
    fn test_filter_favourite_albums_unchanged() {
        let db = setup();
        let artist = seed_artist(&db, "ar1", "Radiohead");
        let fav = seed_album(&db, "al1", "OK Computer", artist, Some(1997));
        let _normal = seed_album(&db, "al2", "Kid A", artist, Some(2000));
        db.update_album_rating("al1", Some(10.0)).unwrap();

        let params = AlbumFilterParams {
            favourite_albums: true,
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(&fav));
    }

    #[test]
    fn test_filter_favourite_tracks_matches_albums_with_starred_track() {
        let db = setup();
        let artist = seed_artist(&db, "ar1", "Radiohead");
        let with_fav = seed_album(&db, "al1", "OK Computer", artist, Some(1997));
        let without_fav = seed_album(&db, "al2", "Kid A", artist, Some(2000));
        seed_track(&db, "tr1", "Paranoid Android", with_fav, artist);
        seed_track(&db, "tr2", "Karma Police", with_fav, artist);
        seed_track(&db, "tr3", "Idioteque", without_fav, artist);
        db.update_track_rating("tr2", Some(10.0)).unwrap();

        let params = AlbumFilterParams {
            favourite_tracks: true,
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(&with_fav));
    }

    #[test]
    fn test_filter_favourite_albums_and_tracks_combine_with_and() {
        let db = setup();
        let artist = seed_artist(&db, "ar1", "Radiohead");
        // Album-fav AND track-fav: matches.
        let both = seed_album(&db, "al1", "OK Computer", artist, Some(1997));
        seed_track(&db, "tr1", "Paranoid Android", both, artist);
        db.update_album_rating("al1", Some(10.0)).unwrap();
        db.update_track_rating("tr1", Some(10.0)).unwrap();

        // Album-fav only: excluded when both filters active.
        let album_only = seed_album(&db, "al2", "Kid A", artist, Some(2000));
        seed_track(&db, "tr2", "Idioteque", album_only, artist);
        db.update_album_rating("al2", Some(10.0)).unwrap();

        // Track-fav only: excluded when both filters active.
        let track_only = seed_album(&db, "al3", "In Rainbows", artist, Some(2007));
        seed_track(&db, "tr3", "Reckoner", track_only, artist);
        db.update_track_rating("tr3", Some(10.0)).unwrap();

        let params = AlbumFilterParams {
            favourite_albums: true,
            favourite_tracks: true,
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(&both));
    }

    #[test]
    fn test_populate_album_favourite_tracks_marks_album() {
        let db = setup();
        let artist = seed_artist(&db, "ar1", "Radiohead");
        seed_album(&db, "al1", "OK Computer", artist, Some(1997));
        seed_track(&db, "tr1", "Paranoid Android", db.album_id("al1").unwrap().unwrap(), artist);
        db.update_track_rating("tr1", Some(10.0)).unwrap();

        let albums = db.all_albums().unwrap();
        let target = albums.iter().find(|a| a.rating_key == "al1").unwrap();
        assert!(target.has_favourite_track);
    }

    #[test]
    fn test_filter_genres_field_is_ignored_at_db_layer() {
        // The DB function intentionally ignores `genres` — that intersection
        // lives in the command layer where the GenreMapper is available.
        // This test just guards against accidentally reintroducing genre
        // filtering here without the mapper context.
        let db = setup();
        let ca = seed_artist_with_country(&db, "ar1", "Arcade Fire", "Canada");
        seed_album(&db, "al1", "Funeral", ca, Some(2004));

        let params = AlbumFilterParams {
            genres: vec!["Indie Rock".into()],
            ..Default::default()
        };
        // Album has no genres tagged but the DB function should still return it
        // (filter is a no-op at this layer — caller is expected to apply genre
        // intersection on top).
        assert_eq!(db.filtered_album_internal_ids(&params).unwrap().len(), 1);
    }

    #[test]
    fn test_distinct_artist_countries_tokenises_comma_joined() {
        let db = setup();
        seed_artist_with_country(&db, "ar1", "Mogwai", "Scotland, United Kingdom");
        seed_artist_with_country(&db, "ar2", "Arcade Fire", "Canada");
        // Same canonical country in a different case shouldn't produce a
        // duplicate entry.
        seed_artist_with_country(&db, "ar3", "Other", "canada");

        let names = db.distinct_artist_countries().unwrap();
        // Must be tokenised: "Scotland, United Kingdom" → two separate entries.
        assert!(names.iter().any(|n| n == "Scotland"));
        assert!(names.iter().any(|n| n == "United Kingdom"));
        // Case-insensitive dedupe.
        let canada_count = names.iter().filter(|n| n.eq_ignore_ascii_case("Canada")).count();
        assert_eq!(canada_count, 1);
        // No raw "Scotland, United Kingdom" compound left over.
        assert!(!names.iter().any(|n| n.contains(',')));
    }

    /// Seed a single track with an explicit (or absent) duration so duration
    /// filtering can be exercised. Track/disc numbers are irrelevant here.
    fn seed_track_dur(
        db: &CacheDatabase,
        source_id: &str,
        album_id: i64,
        artist_id: i64,
        duration_ms: Option<i64>,
    ) {
        db.batch_upsert_tracks(&[TrackUpsertRow {
            title: source_id.into(),
            album_id,
            artist_id,
            track_number: Some(1),
            disc_number: Some(1),
            duration_ms,
            source_id: source_id.into(),
            codec: Some("flac".into()),
            part_key: None,
            stream_id: None,
            user_rating: None,
            bitrate: Some(1411),
            track_artist: None,
            updated_at: Some(1000),
            file_size_bytes: None,
            rating_count: None,
            view_count: None,
            last_viewed_at: None,
        }])
        .unwrap();
    }

    #[test]
    fn test_album_ids_within_duration_bounds() {
        let db = setup();
        let ar = seed_artist(&db, "ar1", "Various");
        // Three albums of distinct total runtime (two tracks each).
        let short = seed_album(&db, "al_short", "Short", ar, None); // 20 min
        seed_track_dur(&db, "t_s1", short, ar, Some(600_000));
        seed_track_dur(&db, "t_s2", short, ar, Some(600_000));
        let mid = seed_album(&db, "al_mid", "Mid", ar, None); // 40 min
        seed_track_dur(&db, "t_m1", mid, ar, Some(1_200_000));
        seed_track_dur(&db, "t_m2", mid, ar, Some(1_200_000));
        let long = seed_album(&db, "al_long", "Long", ar, None); // 80 min
        seed_track_dur(&db, "t_l1", long, ar, Some(2_400_000));
        seed_track_dur(&db, "t_l2", long, ar, Some(2_400_000));

        // Window 37-43 min around a 40 min target: only the mid album.
        let win = db
            .album_ids_within_duration(Some(37 * 60_000), Some(43 * 60_000))
            .unwrap();
        assert_eq!(win, HashSet::from([mid]));

        // Min-only: 40 min and up.
        let min_only = db.album_ids_within_duration(Some(40 * 60_000), None).unwrap();
        assert_eq!(min_only, HashSet::from([mid, long]));

        // Max-only: 40 min and under.
        let max_only = db.album_ids_within_duration(None, Some(40 * 60_000)).unwrap();
        assert_eq!(max_only, HashSet::from([short, mid]));
    }

    #[test]
    fn test_album_ids_within_duration_excludes_null_durations() {
        let db = setup();
        let ar = seed_artist(&db, "ar1", "Various");
        let known = seed_album(&db, "al_known", "Known", ar, None);
        seed_track_dur(&db, "t_k1", known, ar, Some(1_200_000)); // 20 min
        // An album whose every track lacks a duration: SUM is NULL → excluded.
        let unknown = seed_album(&db, "al_unknown", "Unknown", ar, None);
        seed_track_dur(&db, "t_u1", unknown, ar, None);
        seed_track_dur(&db, "t_u2", unknown, ar, None);

        let ids = db
            .album_ids_within_duration(Some(10 * 60_000), Some(120 * 60_000))
            .unwrap();
        assert_eq!(ids, HashSet::from([known]));
        assert!(!ids.contains(&unknown));
    }

    #[test]
    fn test_filtered_album_internal_ids_duration_and_year_combine() {
        let db = setup();
        let ar = seed_artist(&db, "ar1", "Various");
        // Two ~40 min albums, different years; one 80 min album in range year.
        let a_80s = seed_album(&db, "al_80s", "Eighties Forty", ar, Some(1985));
        seed_track_dur(&db, "t_80a", a_80s, ar, Some(1_200_000));
        seed_track_dur(&db, "t_80b", a_80s, ar, Some(1_200_000));
        let a_90s = seed_album(&db, "al_90s", "Nineties Forty", ar, Some(1995));
        seed_track_dur(&db, "t_90a", a_90s, ar, Some(1_200_000));
        seed_track_dur(&db, "t_90b", a_90s, ar, Some(1_200_000));
        let a_80s_long = seed_album(&db, "al_80s_long", "Eighties Eighty", ar, Some(1986));
        seed_track_dur(&db, "t_80l1", a_80s_long, ar, Some(2_400_000));
        seed_track_dur(&db, "t_80l2", a_80s_long, ar, Some(2_400_000));

        // 80s AND ~40 min → only the 40 min 80s album (AND, not OR).
        let params = AlbumFilterParams {
            year_min: Some(1980),
            year_max: Some(1989),
            duration_min_ms: Some(37 * 60_000),
            duration_max_ms: Some(43 * 60_000),
            ..Default::default()
        };
        let ids = db.filtered_album_internal_ids(&params).unwrap();
        assert_eq!(ids, HashSet::from([a_80s]));
    }

    /// The `artists` and `albums` tables exactly as the first release
    /// created them. A database from that era must open cleanly and
    /// end up with the current column set.
    const FIRST_RELEASE_SCHEMA: &str = "
        CREATE TABLE artists (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            sortName TEXT,
            sourceId TEXT NOT NULL UNIQUE,
            artUrl TEXT,
            summary TEXT,
            updatedAt INTEGER
        );
        CREATE TABLE albums (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            artistId INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
            year INTEGER,
            sourceId TEXT NOT NULL UNIQUE,
            artUrl TEXT,
            updatedAt INTEGER,
            rating DOUBLE,
            studio TEXT,
            ultraBlurColors TEXT,
            addedAt INTEGER,
            lastViewedAt INTEGER
        );
        INSERT INTO artists (id, name, sourceId) VALUES (1, 'Artist', 'ar1');
        INSERT INTO albums (id, title, artistId, sourceId) VALUES (1, 'Album', 1, 'al1');";

    fn first_release_database(dir: &tempfile::TempDir) -> std::path::PathBuf {
        let path = dir.path().join("library_cache.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(FIRST_RELEASE_SCHEMA)
            .unwrap();
        path
    }

    fn column_names(db: &CacheDatabase, table: &str) -> Vec<String> {
        let conn = db.conn.lock();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY name"
            ))
            .unwrap();
        let names = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        names
    }

    #[test]
    fn opening_a_first_release_database_adds_every_current_albums_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = first_release_database(&dir);
        let upgraded = CacheDatabase::open(&path).unwrap();
        let fresh = setup();
        assert_eq!(
            column_names(&upgraded, "albums"),
            column_names(&fresh, "albums")
        );
    }

    #[test]
    fn palette_cache_round_trips_on_a_first_release_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = first_release_database(&dir);
        let db = CacheDatabase::open(&path).unwrap();
        let palette = crate::models::VibrantPalette {
            vibrant: Some("112233".into()),
            dark_vibrant: None,
            light_vibrant: None,
            muted: None,
            dark_muted: None,
            light_muted: None,
        };
        db.set_album_palette("al1", &palette).unwrap();
        let info = db.album_colors("al1").unwrap();
        assert_eq!(info.palette.unwrap().vibrant.as_deref(), Some("112233"));
    }

    fn art_colors(thumb: &str, top_left: &str) -> crate::models::ArtBlurColors {
        crate::models::ArtBlurColors {
            thumb: thumb.into(),
            colors: crate::models::UltraBlurColors {
                top_left: top_left.into(),
                top_right: "222222".into(),
                bottom_right: "333333".into(),
                bottom_left: "444444".into(),
            },
        }
    }

    #[test]
    fn art_colors_round_trip_on_a_first_release_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = first_release_database(&dir);
        let db = CacheDatabase::open(&path).unwrap();
        assert_eq!(db.album_colors("al1").unwrap().art_colors, None);
        let saved = art_colors("/library/metadata/1/thumb/1700000000", "111111");
        db.set_album_art_colors("al1", &saved).unwrap();
        assert_eq!(db.album_colors("al1").unwrap().art_colors, Some(saved));
    }

    #[test]
    fn art_colors_are_replaced_by_a_later_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = first_release_database(&dir);
        let db = CacheDatabase::open(&path).unwrap();
        db.set_album_art_colors("al1", &art_colors("/t/1", "111111")).unwrap();
        let newer = art_colors("/t/2", "aaaaaa");
        db.set_album_art_colors("al1", &newer).unwrap();
        assert_eq!(db.album_colors("al1").unwrap().art_colors, Some(newer));
    }

    /// Every table's columns before any `ALTER TABLE` step ran: the oldest
    /// shape a database on disk can have. `CREATE TABLE IF NOT EXISTS` never
    /// touches an existing table, so a column added to a `CREATE TABLE`
    /// statement reaches upgraded databases only through an `ALTER TABLE`
    /// step in `configure_and_migrate`. A new column belongs in that step,
    /// never in this list; a new table goes here with all of its columns.
    const PRE_MIGRATION_COLUMNS: &[(&str, &[&str])] = &[
        ("artists", &["id", "name", "sortName", "sourceId", "artUrl", "summary", "updatedAt"]),
        (
            "albums",
            &[
                "id", "title", "artistId", "year", "sourceId", "artUrl", "updatedAt", "rating",
                "studio", "ultraBlurColors", "addedAt", "lastViewedAt",
            ],
        ),
        (
            "tracks",
            &[
                "id", "title", "albumId", "artistId", "trackNumber", "discNumber", "durationMs",
                "sourceId", "codec", "partKey", "updatedAt", "streamId", "userRating", "bitrate",
                "trackArtist",
            ],
        ),
        (
            "downloads",
            &["ratingKey", "albumRatingKey", "filePath", "sizeBytes", "codec", "downloadedAt"],
        ),
        ("genres", &["id", "name"]),
        ("album_genres", &["albumId", "genreId"]),
        ("collections", &["id", "name"]),
        ("album_collections", &["albumId", "collectionId"]),
        ("playlists", &["id", "sourceId", "title", "smart", "trackCount", "durationMs", "thumb"]),
        ("playlist_items", &["id", "playlistId", "plexItemId", "trackSourceId", "position"]),
        ("sync_marks", &["libraryKey", "changedSince"]),
    ];

    fn table_names(db: &CacheDatabase) -> Vec<String> {
        let conn = db.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table'
                   AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'tracks_fts%'
                 ORDER BY name",
            )
            .unwrap();
        let names = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        names
    }

    #[test]
    fn every_table_is_listed_with_its_pre_migration_columns() {
        let mut listed: Vec<String> =
            PRE_MIGRATION_COLUMNS.iter().map(|(t, _)| t.to_string()).collect();
        listed.sort();
        assert_eq!(
            table_names(&setup()),
            listed,
            "a new table needs an entry in PRE_MIGRATION_COLUMNS"
        );
    }

    #[test]
    fn opening_a_pre_migration_database_adds_every_current_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library_cache.db");
        let schema: String = PRE_MIGRATION_COLUMNS
            .iter()
            .map(|(table, cols)| {
                let cols: Vec<String> = cols
                    .iter()
                    .map(|c| if *c == "id" { "id INTEGER PRIMARY KEY".into() } else { c.to_string() })
                    .collect();
                format!("CREATE TABLE {table} ({});\n", cols.join(", "))
            })
            .collect();
        Connection::open(&path).unwrap().execute_batch(&schema).unwrap();

        let upgraded = CacheDatabase::open(&path).unwrap();
        let fresh = setup();
        for (table, _) in PRE_MIGRATION_COLUMNS {
            assert_eq!(
                column_names(&upgraded, table),
                column_names(&fresh, table),
                "{table}: a column in CREATE TABLE has no ALTER TABLE step in configure_and_migrate"
            );
        }
    }

    #[test]
    fn populate_album_tags_fills_genres_and_collections() {
        let db = setup();
        let ar = seed_artist(&db, "ar1", "Slayer");
        let a1 = seed_album(&db, "al1", "Reign in Blood", ar, Some(1986));
        seed_album(&db, "al2", "South of Heaven", ar, Some(1988));
        let rock = db.upsert_genre("Rock").unwrap();
        let thrash = db.upsert_genre("Thrash").unwrap();
        db.link_album_genre(a1, rock).unwrap();
        db.link_album_genre(a1, thrash).unwrap();
        let faves = db.upsert_collection("Faves").unwrap();
        db.link_album_collection(a1, faves).unwrap();

        let mut albums: Vec<Album> = ["al1", "al2"]
            .iter()
            .map(|sid| {
                let mut a = db.album_by_source_id(sid).unwrap().unwrap();
                a.genres.clear();
                a.collections.clear();
                a
            })
            .collect();
        db.populate_album_genres(&mut albums).unwrap();
        db.populate_album_collections(&mut albums).unwrap();

        let mut genres = albums[0].genres.clone();
        genres.sort();
        assert_eq!(genres, ["Rock", "Thrash"]);
        assert_eq!(albums[0].collections, ["Faves"]);
        assert!(albums[1].genres.is_empty());
        assert!(albums[1].collections.is_empty());
    }
}
