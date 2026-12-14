//! Reviewed markers share the existing media clock. Only annotations made here can be undone.
use super::{Store, SESSION_MODE_SESSION};
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use std::collections::BTreeSet;

pub struct Mark<'a> {
    pub kind: &'a str,
    pub offset_ms: i64,
    /// Absent for a marker placed directly by the operator.
    pub confidence: Option<u8>,
}

fn annotation(confidence: Option<u8>) -> String {
    match confidence {
        Some(score) => format!(r#"{{"source":"replayed_visual","confidence":{score}}}"#),
        None => r#"{"source":"replayed_review"}"#.into(),
    }
}

fn is_own_marker(payload: &str) -> bool {
    payload == r#"{"source":"replayed_review"}"#
        || payload
            .strip_prefix(r#"{"source":"replayed_visual","confidence":"#)
            .and_then(|tail| tail.strip_suffix('}'))
            .and_then(|score| score.parse::<u8>().ok())
            .is_some_and(|score| score <= 100 && payload == annotation(Some(score)))
}

impl Store {
    /// Apply an entire review in one transaction. SQLite can reuse a deleted session ID,
    /// so require the session's original start stamp as well as its ID.
    pub fn edit_review_markers(
        &self,
        id: i64,
        started_at_ms: i64,
        additions: &[Mark<'_>],
        remove: &[i64],
    ) -> Result<usize> {
        ensure!(
            (1..=1024).contains(&(additions.len() + remove.len())),
            "Select 1 to 1024 markers."
        );
        let tx = self.immediate_tx()?;
        let session = self
            .get_session(id)?
            .context("This session no longer exists.")?;
        ensure!(
            session.started_at_ms == started_at_ms
                && session.ended_at_ms.is_some()
                && session.mode == SESSION_MODE_SESSION
                && session.final_path.is_some()
                && session.duration_ms > 0,
            "Choose a finished session with saved footage."
        );
        let mut changed = 0;
        if !remove.is_empty() {
            for &event in remove {
                let payload: Option<String> = tx.query_row(
                    "SELECT payload FROM events WHERE id=?1 AND session_id=?2 AND clip_id IS NULL",
                    params![event, id], |r| r.get(0),
                ).context("This marker is no longer editable.")?;
                ensure!(
                    payload.as_deref().is_some_and(is_own_marker),
                    "Only review markers can be removed."
                );
                changed += tx.execute(
                    "DELETE FROM events WHERE id=?1 AND session_id=?2 AND clip_id IS NULL",
                    params![event, id],
                )?;
            }
        }

        if !additions.is_empty() {
            let mut query = tx.prepare("SELECT kind, at FROM events WHERE session_id=?1")?;
            let mut existing = query
                .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<BTreeSet<_>>>()?;
            let mut insert =
                tx.prepare("INSERT INTO events (session_id,kind,at,payload) VALUES (?1,?2,?3,?4)")?;
            for mark in additions {
                ensure!(
                    matches!(
                        mark.kind,
                        "kill"
                            | "death"
                            | "assist"
                            | "headshot"
                            | "clutch"
                            | "round_won"
                            | "round_lost"
                            | "objective"
                            | "round_mvp"
                            | "kill_streak"
                            | "level_up"
                            | "goal"
                            | "goal_assist"
                            | "save"
                            | "demolition"
                            | "bookmark"
                            | "game_start"
                            | "game_end"
                    ) && mark.confidence.is_none_or(|score| score <= 100),
                    "Choose a supported marker kind and confidence."
                );
                ensure!(
                    (0..session.duration_ms).contains(&mark.offset_ms),
                    "A marker lies outside the session."
                );
                let at = session
                    .media_epoch_ms
                    .checked_add(mark.offset_ms)
                    .context("Invalid media time.")?;
                if existing.insert((mark.kind.to_owned(), at)) {
                    changed +=
                        insert.execute(params![id, mark.kind, at, annotation(mark.confidence)])?;
                }
            }
        }
        tx.commit()?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NewEvent;

    fn start(store: &Store) -> i64 {
        store
            .start_session(
                Some("test"),
                SESSION_MODE_SESSION,
                99_000,
                "scratch",
                24_500,
            )
            .unwrap()
    }

    fn finish(store: &Store, id: i64) {
        store
            .end_session(id, 110_000, Some("session.mp4"), 1024, 10_000)
            .unwrap();
    }

    fn mark(offset_ms: i64) -> Mark<'static> {
        Mark {
            kind: "kill",
            offset_ms,
            confidence: Some(94),
        }
    }

    #[test]
    fn repeat_scan_is_idempotent_and_uses_media_time() {
        let store = Store::open_in_memory().unwrap();
        store.migrate().unwrap();
        let id = start(&store);
        finish(&store, id);
        let add = || store.edit_review_markers(id, 99_000, &[mark(3000), mark(1), mark(1)], &[]);
        assert_eq!(add().unwrap(), 2);
        assert_eq!(add().unwrap(), 0);
        let rows = store.events_for_session(id).unwrap();
        assert_eq!(
            rows.iter().map(|e| e.offset_ms).collect::<Vec<_>>(),
            [1, 3000]
        );
        assert_eq!(
            rows[0].payload.as_deref(),
            Some(r#"{"source":"replayed_visual","confidence":94}"#)
        );
        assert_eq!(
            store
                .edit_review_markers(id, 99_000, &[], &[rows[1].id])
                .unwrap(),
            1
        );
        assert_eq!(store.events_for_session(id).unwrap().len(), 1);
    }

    #[test]
    fn invalid_edits_do_not_touch_another_marker_or_a_running_or_replaced_session() {
        let store = Store::open_in_memory().unwrap();
        store.migrate().unwrap();
        let id = start(&store);
        assert!(store
            .edit_review_markers(id, 99_000, &[mark(1)], &[])
            .is_err());
        finish(&store, id);
        assert!(store.edit_review_markers(id, 0, &[mark(1)], &[]).is_err());
        for invalid in [
            mark(-1),
            mark(10_000),
            Mark {
                kind: "unknown",
                ..mark(4)
            },
            Mark {
                confidence: Some(101),
                ..mark(4)
            },
        ] {
            assert!(store
                .edit_review_markers(id, 99_000, &[mark(2), invalid], &[])
                .is_err());
        }
        assert!(store.events_for_session(id).unwrap().is_empty());
        let feed = store
            .insert_event(&NewEvent {
                session_id: Some(id),
                kind: "kill".into(),
                at_ms: 24_500,
                payload: None,
                clip_id: None,
            })
            .unwrap();
        store
            .edit_review_markers(
                id,
                99_000,
                &[Mark {
                    confidence: None,
                    ..mark(1)
                }],
                &[],
            )
            .unwrap();
        let manual = store.events_for_session(id).unwrap()[1].id;
        assert!(store
            .edit_review_markers(id, 99_000, &[], &[manual, feed])
            .is_err());
        let other = start(&store);
        finish(&store, other);
        assert!(store
            .edit_review_markers(other, 99_000, &[], &[manual])
            .is_err());
        assert_eq!(store.events_for_session(id).unwrap().len(), 2);
    }
}
