use std::collections::{HashMap, HashSet};

use rusqlite::params;

use super::db::{CacheDatabase, CacheError};
use super::tags::{COLLECTIONS, GENRES};

impl CacheDatabase {
    /// Batch upsert genres and album ↔ genre links. `items` is `(album_id, genre_names)`.
    pub fn batch_upsert_genres_and_links(
        &self,
        items: &[(i64, Vec<String>)],
    ) -> Result<(), CacheError> {
        self.batch_upsert_tags_and_links(&GENRES, items)
    }

    /// Upsert a genre name case-insensitively and return its id.
    pub fn upsert_genre(&self, name: &str) -> Result<i64, CacheError> {
        self.upsert_tag(&GENRES, name)
    }

    /// Link an album to a genre. Duplicate links are ignored.
    pub fn link_album_genre(&self, album_id: i64, genre_id: i64) -> Result<(), CacheError> {
        self.link_album_tag(&GENRES, album_id, genre_id)
    }

    /// Replace all genres for an album.
    pub fn set_album_genres(&self, album_id: i64, genre_ids: &[i64]) -> Result<(), CacheError> {
        self.set_album_tags(&GENRES, album_id, genre_ids)
    }

    /// Atomically update album deep metadata (genres, collections, rating, studio, colors).
    /// `COALESCE` preserves existing values when new values are `NULL`.
    #[allow(clippy::too_many_arguments)]
    pub fn update_album_deep_metadata(
        &self,
        album_id: i64,
        genre_names: &[String],
        collection_names: &[String],
        rating: Option<f64>,
        studio: Option<&str>,
        colors_json: Option<&str>,
        format: Option<&str>,
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        let tx = conn.unchecked_transaction()?;

        tx.execute(
            "UPDATE albums SET
                rating = COALESCE(?1, albums.rating),
                studio = COALESCE(?2, albums.studio),
                ultraBlurColors = COALESCE(?3, albums.ultraBlurColors),
                format = COALESCE(?4, albums.format)
             WHERE id = ?5",
            params![rating, studio, colors_json, format, album_id],
        )?;

        GENRES.unlink_album(&tx, album_id)?;
        GENRES.link_names(&tx, [(album_id, genre_names)])?;

        COLLECTIONS.unlink_album(&tx, album_id)?;
        COLLECTIONS.link_names(&tx, [(album_id, collection_names)])?;

        tx.commit()?;
        Ok(())
    }

    /// Genre name → set of album IDs.
    pub fn genre_album_sets(&self) -> Result<HashMap<String, HashSet<i64>>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT g.name, ag.albumId
             FROM album_genres ag
             JOIN genres g ON g.id = ag.genreId",
        )?;
        let mut map: HashMap<String, HashSet<i64>> = HashMap::new();
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (name, album_id) = row?;
            map.entry(name).or_default().insert(album_id);
        }
        Ok(map)
    }

    /// Genre names for an album.
    pub fn album_genres(&self, source_id: &str) -> Result<Vec<String>, CacheError> {
        self.album_tags(&GENRES, source_id)
    }

    /// Album IDs tagged with any of the given genre names.
    pub fn album_ids_for_genre_names(
        &self,
        genre_names: &[String],
    ) -> Result<HashSet<i64>, CacheError> {
        self.album_ids_for_tag_names(&GENRES, genre_names)
    }

    /// Album IDs for favourited albums (rating >= 10).
    pub fn album_ids_for_favourites(&self) -> Result<HashSet<i64>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id FROM albums WHERE rating IS NOT NULL AND rating >= 10.0",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        Ok(set)
    }
}
