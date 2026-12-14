//! Shared queries for the two album tag tables, `genres` and `collections`.
//! Each is a NOCASE-unique `name` table joined to albums through its own
//! junction table; only the table and column names differ.

use std::collections::HashSet;

use rusqlite::{params, Connection};

use super::db::{CacheDatabase, CacheError};

pub(super) struct TagTable {
    /// The tag table (`id`, `name`).
    table: &'static str,
    /// The album ↔ tag junction table (`albumId`, `fk`).
    junction: &'static str,
    /// The junction's tag-id column.
    fk: &'static str,
}

pub(super) const GENRES: TagTable = TagTable {
    table: "genres",
    junction: "album_genres",
    fk: "genreId",
};

pub(super) const COLLECTIONS: TagTable = TagTable {
    table: "collections",
    junction: "album_collections",
    fk: "collectionId",
};

impl TagTable {
    fn insert_name_sql(&self) -> String {
        format!("INSERT INTO {} (name) VALUES (?1) ON CONFLICT(name) DO NOTHING", self.table)
    }

    fn id_for_name_sql(&self) -> String {
        format!("SELECT id FROM {} WHERE name = ?1 COLLATE NOCASE", self.table)
    }

    fn link_sql(&self) -> String {
        format!(
            "INSERT OR IGNORE INTO {} (albumId, {}) VALUES (?1, ?2)",
            self.junction, self.fk
        )
    }

    /// Upserts each name and links it to its album. `conn` is usually an
    /// open transaction, which the caller commits.
    pub(super) fn link_names<'a>(
        &self,
        conn: &Connection,
        items: impl IntoIterator<Item = (i64, &'a [String])>,
    ) -> Result<(), CacheError> {
        let mut name_stmt = conn.prepare_cached(&self.insert_name_sql())?;
        let mut id_stmt = conn.prepare_cached(&self.id_for_name_sql())?;
        let mut link_stmt = conn.prepare_cached(&self.link_sql())?;
        for (album_id, names) in items {
            for name in names {
                name_stmt.execute(params![name])?;
                let tag_id: i64 = id_stmt.query_row(params![name], |r| r.get(0))?;
                link_stmt.execute(params![album_id, tag_id])?;
            }
        }
        Ok(())
    }

    /// Removes every tag link of `album_id`.
    pub(super) fn unlink_album(&self, conn: &Connection, album_id: i64) -> Result<(), CacheError> {
        conn.execute(
            &format!("DELETE FROM {} WHERE albumId = ?1", self.junction),
            params![album_id],
        )?;
        Ok(())
    }
}

impl CacheDatabase {
    /// Batch upsert tags and album ↔ tag links. `items` is `(album_id, names)`.
    pub(super) fn batch_upsert_tags_and_links(
        &self,
        tags: &TagTable,
        items: &[(i64, Vec<String>)],
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        let tx = conn.unchecked_transaction()?;
        tags.link_names(&tx, items.iter().map(|(id, names)| (*id, names.as_slice())))?;
        tx.commit()?;
        Ok(())
    }

    /// Upsert a tag name case-insensitively and return its id.
    pub(super) fn upsert_tag(&self, tags: &TagTable, name: &str) -> Result<i64, CacheError> {
        let conn = self.conn.lock();
        conn.execute(&tags.insert_name_sql(), params![name])?;
        let id: i64 = conn.query_row(&tags.id_for_name_sql(), params![name], |r| r.get(0))?;
        Ok(id)
    }

    /// Link an album to a tag. Duplicate links are ignored.
    pub(super) fn link_album_tag(
        &self,
        tags: &TagTable,
        album_id: i64,
        tag_id: i64,
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        conn.execute(&tags.link_sql(), params![album_id, tag_id])?;
        Ok(())
    }

    /// Replace all of an album's tags with `tag_ids`.
    pub(super) fn set_album_tags(
        &self,
        tags: &TagTable,
        album_id: i64,
        tag_ids: &[i64],
    ) -> Result<(), CacheError> {
        let conn = self.conn.lock();
        let tx = conn.unchecked_transaction()?;
        tags.unlink_album(&tx, album_id)?;
        {
            let mut stmt = tx.prepare_cached(&tags.link_sql())?;
            for tag_id in tag_ids {
                stmt.execute(params![album_id, tag_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// An album's tag names, sorted case-insensitively.
    pub(super) fn album_tags(
        &self,
        tags: &TagTable,
        source_id: &str,
    ) -> Result<Vec<String>, CacheError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT t.name FROM {} t
             JOIN {} j ON j.{} = t.id
             JOIN albums a ON a.id = j.albumId
             WHERE a.sourceId = ?1
             ORDER BY t.name COLLATE NOCASE",
            tags.table, tags.junction, tags.fk
        ))?;
        let names = stmt
            .query_map(params![source_id], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(names)
    }

    /// Album IDs tagged with any of `names`.
    pub(super) fn album_ids_for_tag_names(
        &self,
        tags: &TagTable,
        names: &[String],
    ) -> Result<HashSet<i64>, CacheError> {
        if names.is_empty() {
            return Ok(HashSet::new());
        }
        let conn = self.conn.lock();
        let placeholders = names.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        // Explicit COLLATE NOCASE because SQLite IN doesn't inherit the
        // column-level NOCASE collation on `name`.
        let sql = format!(
            "SELECT DISTINCT j.albumId
             FROM {} j
             JOIN {} t ON t.id = j.{}
             WHERE t.name COLLATE NOCASE IN ({})",
            tags.junction, tags.table, tags.fk, placeholders
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(names.iter()), |row| {
            row.get::<_, i64>(0)
        })?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use crate::cache::db::CacheDatabase;
    use crate::cache::upsert::AlbumUpsertRow;
    use std::collections::HashSet;

    fn album(db: &CacheDatabase, sid: &str) -> i64 {
        let artists = db
            .batch_upsert_artists(&[("Artist".into(), None, "ar1".into(), None, None, None, Some(1))])
            .unwrap();
        db.batch_upsert_albums(&[AlbumUpsertRow {
            title: sid.into(),
            artist_id: artists["ar1"],
            year: None,
            source_id: sid.into(),
            art_url: None,
            updated_at: Some(1),
            added_at: None,
            last_viewed_at: None,
            first_genre: None,
            first_collection: None,
            view_count: None,
        }])
        .unwrap()[sid]
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn genre_and_collection_tables_share_semantics() {
        let db = CacheDatabase::open_in_memory().unwrap();
        let a1 = album(&db, "al1");
        let a2 = album(&db, "al2");
        db.batch_upsert_genres_and_links(&[(a1, names(&["Rock", "punk"])), (a2, names(&["ROCK"]))])
            .unwrap();
        db.batch_upsert_collections_and_links(&[(a1, names(&["Faves"])), (a2, names(&["faves", "Live"]))])
            .unwrap();

        // Names upsert case-insensitively: "ROCK" reuses "Rock".
        assert_eq!(db.upsert_genre("rock").unwrap(), db.upsert_genre("Rock").unwrap());
        assert_eq!(db.album_genres("al1").unwrap(), ["punk", "Rock"]);
        assert_eq!(db.album_genres("al2").unwrap(), ["Rock"]);
        assert_eq!(db.album_collections("al2").unwrap(), ["Faves", "Live"]);

        let both: HashSet<i64> = [a1, a2].into_iter().collect();
        assert_eq!(db.album_ids_for_genre_names(&names(&["rock"])).unwrap(), both);
        assert_eq!(db.album_ids_for_collection_names(&names(&["LIVE"])).unwrap(), [a2].into_iter().collect());
        assert!(db.album_ids_for_genre_names(&[]).unwrap().is_empty());

        // Replace, link and deep-metadata rewrite.
        let jazz = db.upsert_genre("Jazz").unwrap();
        db.set_album_genres(a1, &[jazz]).unwrap();
        assert_eq!(db.album_genres("al1").unwrap(), ["Jazz"]);
        let live = db.upsert_collection("live").unwrap();
        db.link_album_collection(a1, live).unwrap();
        db.link_album_collection(a1, live).unwrap();
        assert_eq!(db.album_collections("al1").unwrap(), ["Faves", "Live"]);
        db.set_album_collections(a2, &[]).unwrap();
        assert!(db.album_collections("al2").unwrap().is_empty());
        db.update_album_deep_metadata(a2, &names(&["Ambient"]), &names(&["Night"]), None, None, None, None)
            .unwrap();
        assert_eq!(db.album_genres("al2").unwrap(), ["Ambient"]);
        assert_eq!(db.album_collections("al2").unwrap(), ["Night"]);
        let jazz_link = db.upsert_genre("Jazz").unwrap();
        db.link_album_genre(a2, jazz_link).unwrap();
        assert_eq!(db.album_genres("al2").unwrap(), ["Ambient", "Jazz"]);
    }
}
