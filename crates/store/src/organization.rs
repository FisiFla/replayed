//! Library-only metadata. Moving an item to trash leaves its row, file, storage accounting,
//! favourite protection and event links intact. Normal retention still applies.

use crate::{now_ms, Store};
use anyhow::{ensure, Result};
use rusqlite::params;
use std::collections::HashSet;

/// Bound the time a single collection edit can hold the recorder's write lock.
pub const MAX_COLLECTION_BATCH: usize = 500;
pub const MAX_COLLECTION_NAME_CHARS: usize = 64;

/// Only clips with trash or collection metadata appear in [`Store::clip_organization`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipOrganization {
    pub id: i64,
    /// Wall-clock milliseconds since the Unix epoch when first moved to trash.
    pub trashed_at_ms: Option<i64>,
    /// Exact, case-sensitive display names in ascending order, retained while in trash.
    pub collections: Vec<String>,
}

impl Store {
    /// An editor can outlive a removed row whose numeric id has since been reused.
    pub fn is_active_video(&self, id: i64, created_at_ms: i64) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT 1 FROM clips
             WHERE id = ?1 AND created_at = ?2 AND kind = 'clip'
               AND NOT EXISTS (SELECT 1 FROM clip_trash WHERE clip_id = ?1)",
            )?
            .exists(params![id, created_at_ms])?)
    }

    /// Protect all the sources of a local edit together, or none. Check the original
    /// timestamp as well as the id because a removed row's id can be reused.
    pub fn protect_project_sources(&self, sources: &[(i64, i64)]) -> Result<()> {
        ensure!(
            (1..=64).contains(&sources.len()),
            "Select 1 to 64 video clips."
        );
        let tx = self.immediate_tx()?;
        {
            let mut mark = tx.prepare(
                "UPDATE clips SET favourite = 1
                 WHERE id = ?1 AND created_at = ?2 AND kind = 'clip'
                   AND NOT EXISTS (SELECT 1 FROM clip_trash WHERE clip_id = ?1)",
            )?;
            for &(id, created) in sources {
                ensure!(
                    mark.execute(params![id, created])? == 1,
                    "A project clip changed, was deleted or is not a video. Check the library."
                );
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// One statement for a consistent snapshot, reading only the two metadata tables.
    pub fn clip_organization(&self) -> Result<Vec<ClipOrganization>> {
        let mut stmt = self.conn.prepare(
            "SELECT clip_id, trashed_at_ms, NULL AS name FROM clip_trash
             UNION ALL
             SELECT clip_id, NULL, name FROM clip_collections
             ORDER BY clip_id, name",
        )?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::<ClipOrganization>::new();
        while let Some(row) = rows.next()? {
            let id = row.get(0)?;
            let entry = match result.last_mut() {
                Some(entry) if entry.id == id => entry,
                _ => result.push_mut(ClipOrganization {
                    id,
                    trashed_at_ms: None,
                    collections: Vec::new(),
                }),
            };
            if let Some(name) = row.get(2)? {
                entry.collections.push(name);
            } else {
                entry.trashed_at_ms = Some(row.get(1)?);
            }
        }
        Ok(result)
    }

    /// Move to trash or restore. Repeating the operation preserves the original timestamp.
    pub fn set_clip_trashed(&self, id: i64, trashed: bool) -> Result<()> {
        self.set_trashed(id, None, trashed)
    }

    /// Check the version shown to the user while holding the same writer lock.
    pub fn set_clip_trashed_if_current(
        &self,
        id: i64,
        created_at_ms: i64,
        trashed: bool,
    ) -> Result<()> {
        self.set_trashed(id, Some(created_at_ms), trashed)
    }

    fn set_trashed(&self, id: i64, created_at_ms: Option<i64>, trashed: bool) -> Result<()> {
        let tx = self.immediate_tx()?;
        ensure!(
            tx.prepare("SELECT 1 FROM clips WHERE id = ?1 AND (?2 IS NULL OR created_at = ?2)")?
                .exists(params![id, created_at_ms])?,
            "clip #{id} does not exist or has changed"
        );
        if trashed {
            tx.execute(
                "INSERT INTO clip_trash (clip_id, trashed_at_ms) VALUES (?1, ?2)
                 ON CONFLICT(clip_id) DO NOTHING",
                params![id, now_ms()],
            )?;
        } else {
            tx.execute("DELETE FROM clip_trash WHERE clip_id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Add to or remove from one named collection. Membership changes are idempotent.
    /// A missing or trashed item aborts the entire selection, including earlier changes.
    pub fn update_collection(&self, ids: &[i64], name: &str, add: bool) -> Result<()> {
        self.edit_collection(ids.iter().map(|&id| (id, None)), name, add)
    }

    /// All selected items must still be the originals, including screenshots.
    pub fn update_collection_if_current(
        &self,
        sources: &[(i64, i64)],
        name: &str,
        add: bool,
    ) -> Result<()> {
        self.edit_collection(
            sources.iter().map(|&(id, stamp)| (id, Some(stamp))),
            name,
            add,
        )
    }

    fn edit_collection(
        &self,
        ids: impl ExactSizeIterator<Item = (i64, Option<i64>)> + Clone,
        name: &str,
        add: bool,
    ) -> Result<()> {
        ensure!(
            (1..=MAX_COLLECTION_BATCH).contains(&ids.len()),
            "select 1–{MAX_COLLECTION_BATCH} clips or screenshots"
        );
        let mut seen = HashSet::with_capacity(ids.len());
        ensure!(
            ids.clone().all(|(id, _)| id > 0 && seen.insert(id)),
            "clip ids must be positive and unique"
        );
        ensure!(
            !name.chars().any(char::is_control),
            "a collection name cannot contain control characters"
        );
        let name = name.trim();
        ensure!(
            (1..=MAX_COLLECTION_NAME_CHARS).contains(&name.chars().count()),
            "a collection name must be 1–{MAX_COLLECTION_NAME_CHARS} characters"
        );

        let tx = self.immediate_tx()?;
        {
            let mut active = tx.prepare(
                "SELECT 1 FROM clips WHERE id = ?1 AND (?2 IS NULL OR created_at = ?2)
                 AND NOT EXISTS (SELECT 1 FROM clip_trash WHERE clip_id = ?1)",
            )?;
            let mut edit = tx.prepare(if add {
                "INSERT INTO clip_collections (clip_id, name) VALUES (?1, ?2)
                 ON CONFLICT(clip_id, name) DO NOTHING"
            } else {
                "DELETE FROM clip_collections WHERE clip_id = ?1 AND name = ?2"
            })?;
            for (id, created_at_ms) in ids {
                ensure!(
                    active.exists(params![id, created_at_ms])?,
                    "clip #{id} is missing or in trash, or has changed"
                );
                edit.execute(params![id, name])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
