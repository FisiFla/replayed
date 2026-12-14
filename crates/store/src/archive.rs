//! Portable offline backups. Only data is exchanged. File names and SQL are local constants.

mod local;
pub use local::{
    create_file as create_local_file, directory_id as local_directory_id,
    identity as local_file_id, is_local_path, open_local_file, open_local_log, LocalFileStamp,
};

use crate::{
    normalize_tag, normalize_title, LibraryRoots, Store, Target, CLIP_KIND_CLIP,
    CLIP_KIND_SCREENSHOT, MAX_COLLECTION_NAME_CHARS, MAX_TAGS_PER_CLIP, SESSION_MODE_BUFFER,
    SESSION_MODE_SESSION,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "replayed-backup.json";
const MAX_MANIFEST: u64 = 32 * 1024 * 1024;
const MAX_RECORDINGS: usize = 50_000;
const MAX_EVENTS: usize = 200_000;
const MAX_FILE: u64 = 16 * 1024 * 1024 * 1024 * 1024;
const MAX_NUMBER: u64 = (1 << 53) - 1; // also representable exactly by the desktop
const CHUNK: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub clips: usize,
    pub screenshots: usize,
    /// Includes the metadata of closed replay-buffer sessions.
    pub sessions: usize,
    pub session_files: usize,
    pub events: usize,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    clips: Vec<ClipRecord>,
    sessions: Vec<SessionRecord>,
    events: Vec<EventRecord>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Media {
    bytes: u64,
    sha256: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipRecord {
    id: i64,
    session_id: Option<i64>,
    kind: String,
    media: Media,
    started_at_ms: u64,
    duration_ms: u64,
    codec: String,
    favourite: bool,
    created_at_ms: i64,
    title: Option<String>,
    game: Option<String>,
    tags: Vec<String>,
    collections: Vec<String>,
    trashed_at_ms: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionRecord {
    id: i64,
    mode: String,
    game: Option<String>,
    started_at_ms: i64,
    ended_at_ms: i64,
    media_epoch_ms: i64,
    duration_ms: i64,
    favourite: bool,
    media: Option<Media>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EventRecord {
    id: i64,
    session_id: Option<i64>,
    clip_id: Option<i64>,
    kind: String,
    at_ms: u64,
    payload: Option<String>,
}

/// No path, relative or absolute, is read from the archive. Every leaf is
/// generated from a validated positive id and one of three recording kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Item {
    Clip(i64),
    Screenshot(i64),
    Session(i64),
}

impl Item {
    fn screenshot(self) -> bool {
        matches!(self, Self::Screenshot(_))
    }

    fn name(self) -> String {
        match self {
            Self::Clip(id) => format!("clip-{id}.mp4"),
            Self::Screenshot(id) => format!("screenshot-{id}.png"),
            Self::Session(id) => format!("session-{id}.mp4"),
        }
    }

    fn destination(self, roots: &LibraryRoots, stamp: u128) -> PathBuf {
        match self {
            Self::Session(id) => roots
                .sessions_dir()
                .join(format!("session-{stamp}-{id}.mp4")),
            _ => roots
                .clips_dir()
                .join(format!("restored-{stamp}-{}", self.name())),
        }
    }

    fn check_source(self, roots: &LibraryRoots, path: &Path) -> Result<()> {
        let target = match self {
            Self::Session(_) => Target::SessionFile,
            _ => Target::ClipFile,
        };
        let extension = if self.screenshot() { "png" } else { "mp4" };
        ensure!(
            is_local_path(path)
                && roots.admit(target, path).is_ok()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(extension)),
            "A recording is missing or outside its trusted library folder."
        );
        Ok(())
    }
}

impl ClipRecord {
    fn item(&self) -> Item {
        if self.kind == CLIP_KIND_SCREENSHOT {
            Item::Screenshot(self.id)
        } else {
            Item::Clip(self.id)
        }
    }
}

fn number(n: i64) -> bool {
    (0..=MAX_NUMBER as i64).contains(&n)
}

// SQLite gives new rows the current largest id plus one. Leave one bit of
// headroom so subsequent inserts remain distinct in the desktop's JS numbers.
fn row_id(id: i64) -> bool {
    (1..=(MAX_NUMBER / 2) as i64).contains(&id)
}

fn label(value: &str, max_chars: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= max_chars
        && !value.chars().any(char::is_control)
}

fn identifier(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

// Game integrations store reduced event detail, never raw requests or credentials.
// Keep the original JSON spelling for the review marker ownership check.
fn check_payload(payload: &str) -> Result<()> {
    fn safe(value: &serde_json::Value, depth: usize, keys: &mut usize) -> bool {
        if depth > 8 {
            return false;
        }
        match value {
            serde_json::Value::Object(fields) => fields.iter().all(|(key, value)| {
                // Only fields emitted by the review marker, GSI, League and
                // Rocket League event builders belong in a v1 backup.
                const FIELDS: &str = "source confidence event event_id game game_mode game_time_s
                    adopted_in_progress_events identity last_game_time_s reason result interrupted
                    map killer victim recipient acer assisters monster monster_sub_type stolen
                    kill_streak scoreboard name champion team kills deaths assists cs ward_score
                    is_local generation round player win_team score ct t mode phase final_state
                    adopted_scoreboard final_scoreboard delta total stat bomb_state countdown steamid";
                *keys += 1;
                FIELDS.split_ascii_whitespace().any(|f| f == key) && safe(value, depth + 1, keys)
            }),
            serde_json::Value::Array(items) => items.iter().all(|item| safe(item, depth + 1, keys)),
            _ => true,
        }
    }
    ensure!(payload.len() <= 64 * 1024, "An event payload is too large.");
    let value: serde_json::Value =
        serde_json::from_str(payload).context("Invalid event detail.")?;
    let mut keys = 0;
    ensure!(
        value.is_object() && safe(&value, 0, &mut keys),
        "Unsupported private or invalid event detail."
    );
    // Value keeps only the last occurrence of a key. An earlier occurrence
    // in the original text could hide a private object. In already-valid JSON,
    // each colon outside a string is exactly one object member at any depth.
    let mut bytes = payload.bytes();
    let mut quoted = false;
    let mut original_keys = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => quoted = !quoted,
            b'\\' if quoted => {
                bytes.next();
            }
            b':' if !quoted => original_keys += 1,
            _ => {}
        }
    }
    ensure!(keys == original_keys, "Duplicate event detail field.");
    Ok(())
}

impl Manifest {
    fn files(&self) -> impl Iterator<Item = (Item, &Media)> {
        self.clips.iter().map(|c| (c.item(), &c.media)).chain(
            self.sessions
                .iter()
                .filter_map(|s| Some((Item::Session(s.id), s.media.as_ref()?))),
        )
    }

    fn validate(&self, progress: &mut impl FnMut(u64, u64) -> bool) -> Result<Summary> {
        ensure!(self.version == 1, "Unsupported backup version.");
        ensure!(
            self.clips.len() + self.sessions.len() <= MAX_RECORDINGS
                && self.events.len() <= MAX_EVENTS,
            "This backup contains too many entries."
        );
        let mut bytes = 0u64;
        for (_, media) in self.files() {
            ensure!(
                (1..=MAX_FILE).contains(&media.bytes),
                "Invalid recording size."
            );
            bytes = bytes
                .checked_add(media.bytes)
                .filter(|n| *n <= MAX_NUMBER)
                .context("This backup is too large.")?;
        }
        ensure!(bytes != 0, "No saved recordings to transfer.");
        let mut checkpoint = |index: usize| -> Result<()> {
            ensure!(
                !index.is_multiple_of(256) || progress(0, bytes),
                "Library transfer cancelled."
            );
            Ok(())
        };
        let mut sessions = HashSet::new();
        let mut clips = HashSet::new();
        let mut events = HashSet::new();
        let mut screenshots = 0;
        for (index, session) in self.sessions.iter().enumerate() {
            checkpoint(index)?;
            ensure!(
                row_id(session.id)
                    && sessions.insert(session.id)
                    && matches!(
                        session.mode.as_str(),
                        SESSION_MODE_BUFFER | SESSION_MODE_SESSION
                    )
                    && (session.mode != SESSION_MODE_BUFFER || session.media.is_none())
                    && number(session.started_at_ms)
                    && number(session.ended_at_ms)
                    && session.ended_at_ms >= session.started_at_ms
                    && number(session.media_epoch_ms)
                    && number(session.duration_ms)
                    && session.game.as_deref().is_none_or(|g| label(g, 256)),
                "Invalid session metadata."
            );
        }
        for (index, clip) in self.clips.iter().enumerate() {
            checkpoint(index)?;
            ensure!(
                row_id(clip.id)
                    && clips.insert(clip.id)
                    && clip.session_id.is_none_or(|id| sessions.contains(&id))
                    && number(clip.created_at_ms)
                    && clip.trashed_at_ms.is_none_or(number)
                    && clip.started_at_ms <= MAX_NUMBER
                    && clip.duration_ms <= MAX_NUMBER
                    && identifier(&clip.codec)
                    && clip.game.as_deref().is_none_or(|g| label(g, 256)),
                "Invalid clip metadata."
            );
            match clip.kind.as_str() {
                CLIP_KIND_CLIP => ensure!(
                    clip.duration_ms > 0 && clip.codec != "png",
                    "Invalid video metadata."
                ),
                CLIP_KIND_SCREENSHOT => {
                    ensure!(
                        clip.started_at_ms == 0 && clip.duration_ms == 0 && clip.codec == "png",
                        "Invalid screenshot metadata."
                    );
                    screenshots += 1;
                }
                _ => bail!("Unsupported recording kind."),
            }
            if let Some(title) = &clip.title {
                ensure!(
                    normalize_title(title)?.as_ref() == Some(title),
                    "Invalid clip title."
                );
            }
            ensure!(
                clip.tags.len() <= MAX_TAGS_PER_CLIP
                    && clip
                        .tags
                        .iter()
                        .all(|tag| normalize_tag(tag).as_ref() == Some(tag))
                    && clip.tags.windows(2).all(|pair| pair[0] < pair[1])
                    && clip
                        .collections
                        .iter()
                        .all(|name| label(name, MAX_COLLECTION_NAME_CHARS))
                    && clip.collections.windows(2).all(|pair| pair[0] < pair[1]),
                "Invalid tags or collections."
            );
        }
        for (index, event) in self.events.iter().enumerate() {
            checkpoint(index)?;
            ensure!(
                row_id(event.id)
                    && events.insert(event.id)
                    && identifier(&event.kind)
                    && event.at_ms <= MAX_NUMBER
                    && event.clip_id.is_none_or(|id| clips.contains(&id))
                    && event.session_id.is_none_or(|id| sessions.contains(&id)),
                "Invalid event or missing recording reference."
            );
            if let Some(payload) = &event.payload {
                check_payload(payload)?;
            }
        }
        Ok(Summary {
            clips: self.clips.len() - screenshots,
            screenshots,
            sessions: self.sessions.len(),
            session_files: self.sessions.iter().filter(|s| s.media.is_some()).count(),
            events: self.events.len(),
            bytes,
        })
    }
}

/// Read related metadata in one consistent snapshot. Release the reader before copying
/// any files, so a large backup cannot hold the index lock for the entire transfer.
fn snapshot(store: &Store) -> Result<(Manifest, HashMap<Item, PathBuf>)> {
    let tx = store.conn.unchecked_transaction()?;
    let (recordings, events): (i64, i64) = tx.query_row(
        "SELECT (SELECT count(*) FROM clips) + (SELECT count(*) FROM sessions),
         (SELECT count(*) FROM events)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    ensure!(
        recordings <= MAX_RECORDINGS as i64 && events <= MAX_EVENTS as i64,
        "Too many entries for one backup."
    );
    // Bound the text loaded from the local index too, before materialising
    // potentially large event details, tag groups and collection names.
    let text_bytes: i64 = tx.query_row(
        "SELECT coalesce((SELECT sum(length(CAST(payload AS BLOB))) FROM events), 0)
              + coalesce((SELECT sum(length(CAST(tag AS BLOB)) + 3) FROM clip_tags), 0)
              + coalesce((SELECT sum(length(CAST(name AS BLOB)) + 3) FROM clip_collections), 0)",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        text_bytes <= MAX_MANIFEST as i64,
        "Backup metadata exceeds the supported size."
    );
    let mut paths = HashMap::new();
    let mut sessions = Vec::new();
    for row in store.list_sessions()? {
        let ended_at_ms = row
            .ended_at_ms
            .context("Finish or recover the running session before backup.")?;
        let media = if let Some(path) = row.final_path {
            paths.insert(Item::Session(row.id), path.into());
            Some(Media {
                bytes: row.size_bytes.try_into()?,
                sha256: [255; 32],
            })
        } else {
            None
        };
        sessions.push(SessionRecord {
            id: row.id,
            game: row.game,
            mode: row.mode,
            started_at_ms: row.started_at_ms,
            ended_at_ms,
            media_epoch_ms: row.media_epoch_ms,
            duration_ms: row.duration_ms,
            favourite: row.favourite,
            media,
        });
    }
    let mut organization: HashMap<_, _> = store
        .clip_organization()?
        .into_iter()
        .map(|org| (org.id, org))
        .collect();
    let links = tx
        .prepare("SELECT id, session_id FROM clips WHERE session_id IS NOT NULL")?
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    let mut clips = Vec::new();
    for row in store.list_clips()? {
        let org = organization.remove(&row.id);
        let clip = ClipRecord {
            id: row.id,
            session_id: links.get(&row.id).copied(),
            kind: row.kind,
            media: Media {
                bytes: row.size_bytes,
                sha256: [255; 32],
            },
            started_at_ms: row.started_at_ms,
            duration_ms: row.duration_ms,
            codec: row.codec,
            favourite: row.favourite,
            created_at_ms: row.created_at_ms,
            title: row.title,
            game: row.game,
            tags: row.tags,
            trashed_at_ms: org.as_ref().and_then(|o| o.trashed_at_ms),
            collections: org.map(|o| o.collections).unwrap_or_default(),
        };
        paths.insert(clip.item(), row.path);
        clips.push(clip);
    }
    let events = store
        .list_events()?
        .into_iter()
        .map(|row| EventRecord {
            id: row.id,
            session_id: row.session_id,
            clip_id: row.clip_id,
            kind: row.kind,
            at_ms: row.at_ms,
            payload: row.payload,
        })
        .collect();
    tx.commit()?;
    Ok((
        Manifest {
            version: 1,
            clips,
            sessions,
            events,
        },
        paths,
    ))
}

fn require_empty(store: &Store) -> Result<()> {
    // Deleting a recording detaches its markers. These rows are history,
    // not recordings, and cannot acquire a link to an incoming item.
    let occupied: bool = store.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions) OR EXISTS(SELECT 1 FROM clips)
         OR EXISTS(SELECT 1 FROM events WHERE session_id IS NOT NULL OR clip_id IS NOT NULL)
         OR EXISTS(SELECT 1 FROM pending_deletes)
         OR EXISTS(SELECT 1 FROM clip_trash) OR EXISTS(SELECT 1 FROM clip_tags)
         OR EXISTS(SELECT 1 FROM clip_collections)",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        !occupied,
        "Restore requires an empty library with no pending deletions."
    );
    Ok(())
}

fn scratch_dir(roots: &LibraryRoots, stamp: u128, id: i64) -> PathBuf {
    roots.sessions_dir().join(format!("session-{stamp}-{id}"))
}

fn db_path(path: &Path) -> Result<&str> {
    path.to_str().context("Unsupported library path.")
}

/// The archive never supplies a schema, SQL text or a storage path. Insert only
/// into the app's migrated schema, using the local id-to-path mapping.
fn publish(
    store: &Store,
    roots: &LibraryRoots,
    stamp: u128,
    data: &Manifest,
    transfer: &mut Transfer<'_>,
) -> Result<()> {
    let tx = store.immediate_tx()?;
    require_empty(store)?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO sessions (id, game, started_at, ended_at, scratch_dir, mode, final_path,
             size_bytes, favourite, media_epoch_ms, duration_ms) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?;
        for s in &data.sessions {
            transfer.poll(false)?;
            let path = s
                .media
                .as_ref()
                .map(|_| Item::Session(s.id).destination(roots, stamp));
            insert.execute(params![
                s.id,
                s.game,
                s.started_at_ms,
                s.ended_at_ms,
                db_path(&scratch_dir(roots, stamp, s.id))?,
                s.mode,
                path.as_deref().map(db_path).transpose()?,
                crate::to_i64(s.media.as_ref().map_or(0, |m| m.bytes)),
                s.favourite,
                s.media_epoch_ms,
                s.duration_ms,
            ])?;
        }
        let mut clip = tx.prepare(
            "INSERT INTO clips (id, session_id, path, started_at, duration_ms, size_bytes, codec,
             favourite, created_at, title, game, kind) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        let mut tag = tx.prepare("INSERT INTO clip_tags (clip_id, tag) VALUES (?, ?)")?;
        let mut collection =
            tx.prepare("INSERT INTO clip_collections (clip_id, name) VALUES (?, ?)")?;
        let mut trash =
            tx.prepare("INSERT INTO clip_trash (clip_id, trashed_at_ms) VALUES (?, ?)")?;
        for c in &data.clips {
            transfer.poll(false)?;
            clip.execute(params![
                c.id,
                c.session_id,
                db_path(&c.item().destination(roots, stamp))?,
                crate::to_i64(c.started_at_ms),
                crate::to_i64(c.duration_ms),
                crate::to_i64(c.media.bytes),
                c.codec,
                c.favourite,
                c.created_at_ms,
                c.title,
                c.game,
                c.kind
            ])?;
            for value in &c.tags {
                tag.execute(params![c.id, value])?;
            }
            for value in &c.collections {
                collection.execute(params![c.id, value])?;
            }
            if let Some(at) = c.trashed_at_ms {
                trash.execute(params![c.id, at])?;
            }
        }
        // Timeline ties are ordered by event id. Keep incoming ids where
        // possible, advancing past local history without reordering ties.
        // No other table references an event id.
        let mut events: Vec<_> = data.events.iter().collect();
        events.sort_unstable_by_key(|e| e.id);
        let mut event = tx.prepare(
            "INSERT INTO events (id, session_id, kind, at, payload, clip_id)
             VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO NOTHING",
        )?;
        let mut next = 1;
        for e in events {
            next = next.max(e.id);
            loop {
                transfer.poll(false)?;
                ensure!(row_id(next), "No safe marker id remains for this backup.");
                let inserted = event.execute(params![
                    next,
                    e.session_id,
                    e.kind,
                    crate::to_i64(e.at_ms),
                    e.payload,
                    e.clip_id
                ])?;
                next += 1;
                if inserted == 1 {
                    break;
                }
            }
        }
    }
    transfer.verify()?;
    tx.commit()?;
    Ok(())
}

/// A quick container check is possible without decoding or launching external
/// programs. A matching SHA-256 detects damage, not the origin of a backup.
fn inspect(path: &Path, screenshot: bool, bytes: u64) -> Result<fs::File> {
    let mut file = open_local_file(path)?;
    ensure!(
        file.metadata()?.len() == bytes,
        "A recording size differs from the index."
    );
    let mut header = [0; 24];
    file.read_exact(&mut header)
        .context("Incomplete recording header.")?;
    let field =
        |at| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
    if screenshot {
        ensure!(
            header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && (1..=32768).contains(&field(16))
                && (1..=32768).contains(&field(20)),
            "Expected a PNG screenshot."
        );
    } else {
        ensure!(
            &header[4..8] == b"ftyp"
                && field(0) >= 16
                && field(0) % 4 == 0
                && u64::from(field(0)) < bytes
                && matches!(
                    &header[8..12],
                    b"isom"
                        | b"mp41"
                        | b"mp42"
                        | b"avc1"
                        | b"M4V "
                        | b"iso2"
                        | b"iso4"
                        | b"iso5"
                        | b"iso6"
                ),
            "Expected an MP4 recording."
        );
    }
    file.rewind()?;
    Ok(file)
}

struct Created {
    path: PathBuf,
    id: (u64, u64),
    bytes: Option<u64>,
    // Recorded after closing the writer. Partial files can have any size.
    modified: Option<std::time::SystemTime>,
}

impl Created {
    fn unchanged(&self) -> Result<bool> {
        if let Some(size) = self.bytes {
            let file = open_local_file(&self.path)?;
            if local::identity(&file)? != self.id {
                return Ok(false);
            }
            if let Some(modified) = self.modified {
                let metadata = file.metadata()?;
                return Ok(metadata.len() == size && metadata.modified()? == modified);
            }
            Ok(true)
        } else {
            Ok(local::directory_id(&self.path)? == self.id)
        }
    }

    fn discard(&self) -> Result<()> {
        // A replacement or an in-place edit to a completed copy must survive.
        if self.unchanged()? {
            if self.bytes.is_some() {
                fs::remove_file(&self.path)?;
            } else {
                fs::remove_dir(&self.path)?; // never recursive
            }
        }
        Ok(())
    }
}

struct Transfer<'a> {
    progress: &'a mut dyn FnMut(u64, u64) -> bool,
    total: u64,
    work: u64,
    created: Vec<Created>,
    buffer: Vec<u8>,
    published: bool,
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        if !self.published {
            for entry in self.created.iter().rev() {
                if let Err(error) = entry.discard() {
                    tracing::warn!(%error, "could not safely remove an incomplete transfer entry");
                }
            }
        }
    }
}

impl<'a> Transfer<'a> {
    fn new(total: u64, progress: &'a mut dyn FnMut(u64, u64) -> bool) -> Self {
        Self {
            progress,
            total,
            work: 0,
            created: Vec::new(),
            buffer: vec![0; CHUNK],
            published: false,
        }
    }

    fn poll(&mut self, final_check: bool) -> Result<()> {
        // Count the copy and an independent read of the written bytes equally.
        // Reserve the last byte for the final pre-commit cancellation check.
        let done = if final_check {
            self.total
        } else {
            (self.work / 2).min(self.total - 1)
        };
        ensure!(
            (self.progress)(done, self.total),
            "Library transfer cancelled."
        );
        Ok(())
    }

    fn mkdir(&mut self, path: &Path) -> Result<()> {
        local::create_dir(path)?;
        self.created.push(Created {
            path: path.into(),
            id: local::directory_id(path)?,
            bytes: None,
            modified: None,
        });
        Ok(())
    }

    fn create(&mut self, path: &Path, bytes: u64) -> Result<fs::File> {
        let file = local::create_file(path)?;
        self.created.push(Created {
            path: path.into(),
            id: local::identity(&file)?,
            bytes: Some(bytes),
            modified: None,
        });
        Ok(file)
    }

    fn stream(
        &mut self,
        mut source: fs::File,
        mut sink: impl Write,
        bytes: u64,
    ) -> Result<[u8; 32]> {
        let modified = source.metadata()?.modified()?;
        let mut digest = Sha256::new();
        let mut remaining = bytes;
        while remaining != 0 {
            self.poll(false)?;
            let n = remaining.min(CHUNK as u64) as usize;
            source.read_exact(&mut self.buffer[..n])?;
            digest.update(&self.buffer[..n]);
            sink.write_all(&self.buffer[..n])?;
            remaining -= n as u64;
            self.work += n as u64;
        }
        ensure!(
            source.read(&mut [0])? == 0 && source.metadata()?.modified()? == modified,
            "A recording changed while it was being copied."
        );
        local::identity(&source)?;
        Ok(digest.finalize().into())
    }

    fn copy(
        &mut self,
        item: Item,
        source: &Path,
        destination: &Path,
        bytes: u64,
    ) -> Result<[u8; 32]> {
        let input = inspect(source, item.screenshot(), bytes)?;
        self.copy_opened(item.screenshot(), input, destination, bytes)
    }

    fn copy_opened(
        &mut self,
        screenshot: bool,
        input: fs::File,
        destination: &Path,
        bytes: u64,
    ) -> Result<[u8; 32]> {
        let index = self.created.len();
        let mut output = self.create(destination, bytes)?;
        let digest = self.stream(input, &mut output, bytes)?;
        output.sync_all()?;
        drop(output);
        let written = inspect(destination, screenshot, bytes)?;
        self.created[index].modified = Some(written.metadata()?.modified()?);
        let verified = self.stream(written, std::io::sink(), bytes)?;
        ensure!(
            digest == verified,
            "A copied recording failed verification."
        );
        Ok(digest)
    }

    fn verify(&mut self) -> Result<()> {
        // Run the caller's final cancellation callback before checking identities.
        // No callback or bulk SQL work should separate this check from publication.
        self.poll(true)?;
        for entry in &self.created {
            ensure!(
                (entry.bytes.is_none() || entry.modified.is_some()) && entry.unchanged()?,
                "A transferred file or directory was replaced."
            );
        }
        Ok(())
    }
}

/// Session workspaces, including directories waiting for a cleanup retry.
/// A missing clip can never be restored into one of these locations.
pub fn reserved_scratch_dirs(store: &Store) -> Result<Vec<PathBuf>> {
    let mut stmt = store.conn.prepare(
        "SELECT scratch_dir FROM sessions
         UNION ALL SELECT path FROM pending_deletes WHERE target = 'session_dir'",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0).map(PathBuf::from))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Keep other writers from replacing an index row between the final check
/// and the no-clobber move. Never hold this while copying or calling the UI.
/// No database changes are made, and dropping the guard ends the transaction.
pub fn guard_reconnection(store: &Store) -> Result<impl Drop + '_> {
    store.immediate_tx()
}

/// Copy a chosen original into a private, new staging file. Hand ownership
/// to the caller only after checking the hash, source and destination again.
/// Returns the source stamp followed by the stamp of the verified copy.
pub fn stage_recording(
    source: &Path,
    staged: &Path,
    bytes: u64,
    screenshot: bool,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(LocalFileStamp, LocalFileStamp)> {
    ensure!((24..=MAX_FILE).contains(&bytes), "Invalid recording size.");
    let input = inspect(source, screenshot, bytes)?;
    let original = LocalFileStamp::capture(&input)?;
    let mut transfer = Transfer::new(bytes, progress);
    transfer.copy_opened(screenshot, input, staged, bytes)?;
    let verified = LocalFileStamp::capture(&open_local_file(staged)?)?;
    transfer.verify()?;
    original.open(source)?;
    verified.open(staged)?;
    transfer.published = true;
    Ok((original, verified))
}

fn check_space(available: u64, needed: u64) -> Result<()> {
    ensure!(
        available >= needed,
        "Insufficient local space. Need {needed} bytes, have {available}."
    );
    Ok(())
}

fn read_manifest(archive: &Path) -> Result<Manifest> {
    ensure!(
        is_local_path(archive) && archive.is_dir(),
        "Choose a local backup folder."
    );
    let file =
        open_local_file(&archive.join(MANIFEST)).context("Could not open the backup manifest.")?;
    ensure!(
        file.metadata()?.len() <= MAX_MANIFEST,
        "Backup manifest too large."
    );
    let mut json = Vec::new();
    file.take(MAX_MANIFEST + 1).read_to_end(&mut json)?;
    ensure!(
        json.len() as u64 <= MAX_MANIFEST,
        "Backup manifest too large."
    );
    serde_json::from_slice(&json).context("Invalid backup manifest.")
}

/// Write a new, self-contained folder. Never merge with an existing location.
/// Progress reports effective media bytes copied and verified. Return false to cancel.
pub fn backup(
    store: &Store,
    roots: &LibraryRoots,
    destination: &Path,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Summary> {
    ensure!(
        is_local_path(destination) && !destination.try_exists()?,
        "Choose a new local backup folder."
    );
    let parent = destination.parent().context("Missing parent folder.")?;
    let canonical = parent.canonicalize()?;
    for root in [roots.clips_dir(), roots.sessions_dir()] {
        ensure!(is_local_path(root), "Invalid library location.");
        if root.try_exists()? {
            ensure!(
                !canonical.starts_with(root.canonicalize()?),
                "Choose a backup folder outside the library."
            );
        }
    }
    let (mut data, paths) = snapshot(store)?;
    let summary = data.validate(&mut progress)?;
    let mut transfer = Transfer::new(summary.bytes, &mut progress);
    // The initial digest bytes are all 255, the longest JSON representation.
    let metadata_bytes = serde_json::to_vec(&data)?.len() as u64;
    ensure!(
        metadata_bytes <= MAX_MANIFEST,
        "Backup metadata exceeds the supported size."
    );
    check_space(local::space(parent)?.1, summary.bytes + metadata_bytes)?;
    for (item, media) in data.files() {
        transfer.poll(false)?;
        item.check_source(roots, &paths[&item])?;
        inspect(&paths[&item], item.screenshot(), media.bytes)?;
    }

    transfer.mkdir(destination)?;
    for clip in &mut data.clips {
        let item = clip.item();
        clip.media.sha256 = transfer.copy(
            item,
            &paths[&item],
            &destination.join(item.name()),
            clip.media.bytes,
        )?;
    }
    for session in &mut data.sessions {
        if let Some(media) = &mut session.media {
            let item = Item::Session(session.id);
            media.sha256 = transfer.copy(
                item,
                &paths[&item],
                &destination.join(item.name()),
                media.bytes,
            )?;
        }
    }
    let json = serde_json::to_vec(&data)?;
    #[cfg(unix)]
    local::sync_dir(destination)?;
    transfer.verify()?;
    let mut manifest = transfer.create(&destination.join(MANIFEST), json.len() as u64)?;
    manifest.write_all(&json)?;
    manifest.sync_all()?;
    #[cfg(unix)]
    {
        local::sync_dir(destination)?;
        local::sync_dir(parent)?;
    }
    transfer.published = true;
    Ok(summary)
}

/// Restore only into a library without recordings or pending deletions.
/// Detached event history and unindexed files stay put. Fresh names are
/// created exclusively, never replaced.
pub fn restore(
    store: &Store,
    roots: &LibraryRoots,
    archive: &Path,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Summary> {
    require_empty(store)?;
    let data = read_manifest(archive)?;
    let summary = data.validate(&mut progress)?;
    let mut transfer = Transfer::new(summary.bytes, &mut progress);
    for (item, media) in data.files() {
        transfer.poll(false)?;
        inspect(&archive.join(item.name()), item.screenshot(), media.bytes)?;
    }

    let source = archive.canonicalize()?;
    for root in [roots.clips_dir(), roots.sessions_dir()] {
        ensure!(is_local_path(root), "Invalid library location.");
        if !root.try_exists()? {
            let parent = root.parent().context("Missing library parent.")?;
            ensure!(
                !parent.canonicalize()?.starts_with(&source),
                "The library cannot be inside the backup."
            );
            transfer.mkdir(root)?;
            #[cfg(unix)]
            local::sync_dir(parent)?;
        }
        let target = root.canonicalize()?;
        ensure!(
            !source.starts_with(&target) && !target.starts_with(&source),
            "The backup and library must be separate folders."
        );
    }
    let (clips_disk, clips_free) = local::space(roots.clips_dir())?;
    let (sessions_disk, sessions_free) = local::space(roots.sessions_dir())?;
    if clips_disk == sessions_disk {
        check_space(clips_free, summary.bytes)?;
    } else {
        let clips_bytes = data.clips.iter().map(|c| c.media.bytes).sum::<u64>();
        check_space(clips_free, clips_bytes)?;
        check_space(sessions_free, summary.bytes - clips_bytes)?;
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    for session in &data.sessions {
        transfer.poll(false)?;
        transfer.mkdir(&scratch_dir(roots, stamp, session.id))?;
    }
    for (item, media) in data.files() {
        let digest = transfer.copy(
            item,
            &archive.join(item.name()),
            &item.destination(roots, stamp),
            media.bytes,
        )?;
        ensure!(
            digest == media.sha256,
            "A recording in the backup failed its SHA-256 check."
        );
    }
    #[cfg(unix)]
    for root in [roots.clips_dir(), roots.sessions_dir()] {
        local::sync_dir(root)?;
    }
    publish(store, roots, stamp, &data, &mut transfer)?;
    transfer.published = true;
    Ok(summary)
}
#[cfg(test)]
mod tests;
