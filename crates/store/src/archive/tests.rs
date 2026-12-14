use super::*;
use crate::{review::Mark, NewClip, NewEvent, NewScreenshot};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

const VIDEO: &[u8] = b"\0\0\0\x14ftypisom\0\0\0\x01isom\0\0\0\x08mdat";
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
fn store() -> Store {
    let store = Store::open_in_memory().unwrap();
    store.migrate().unwrap();
    store
}

struct Fixture {
    _dir: TempDir,
    store: Store,
    source: LibraryRoots,
    backup: PathBuf,
    target: LibraryRoots,
}

fn fixture() -> Fixture {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = LibraryRoots::new(root.join("clips"), root.join("sessions"));
    let target = LibraryRoots::new(root.join("restored-clips"), root.join("restored-sessions"));
    let backup = root.join("backup");
    fs::create_dir(source.clips_dir()).unwrap();
    fs::create_dir(source.sessions_dir()).unwrap();
    let path = source.clips_dir().join("original.mp4");
    fs::write(&path, VIDEO).unwrap();
    let store = store();
    store
        .insert_clip(&NewClip {
            path,
            size_bytes: VIDEO.len() as u64,
            codec: "h264".into(),
            duration_ms: 900,
            started_at_ms: 10,
        })
        .unwrap();
    Fixture {
        _dir: dir,
        store,
        source,
        backup,
        target,
    }
}

impl Fixture {
    fn save(&self) -> Result<Summary> {
        backup(&self.store, &self.source, &self.backup, |_, _| true)
    }
}

#[test]
fn reconnect_guard_preserves_pending_paths_and_excludes_another_writer() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("replayed.db");
    let first = Store::open(&db).unwrap();
    first.migrate().unwrap();
    let other = Store::open(&db).unwrap();
    other.conn.busy_timeout(std::time::Duration::ZERO).unwrap();
    first
        .conn
        .execute_batch(
            "INSERT INTO pending_deletes(target,path,queued_at)
         VALUES ('session_dir','scratch',1),('clip_file','queued.mp4',2);",
        )
        .unwrap();
    let guard = guard_reconnection(&first).unwrap();
    assert_eq!(
        reserved_scratch_dirs(&first).unwrap(),
        [PathBuf::from("scratch")]
    );
    assert_eq!(first.reserved_file_paths().unwrap(), ["queued.mp4"]);
    assert!(other
        .conn
        .execute("DELETE FROM pending_deletes", [])
        .is_err());
    drop(guard);
    assert_eq!(
        other
            .conn
            .execute("DELETE FROM pending_deletes", [])
            .unwrap(),
        2
    );
}

#[test]
fn round_trip_library_metadata_events_and_editable_annotations() {
    let f = fixture();
    let source = &f.store;
    let png = f.source.clips_dir().join("frame.png");
    fs::write(&png, IMAGE).unwrap();
    let shot = source
        .insert_screenshot(&NewScreenshot {
            path: png,
            size_bytes: IMAGE.len() as u64,
        })
        .unwrap();
    source.set_favourite(1, true).unwrap();
    source.set_clip_title(1, "Overtime's final play").unwrap();
    source.set_clip_game(1, Some("Test")).unwrap();
    source
        .set_clip_tags(1, &["Short".into(), "Fast".into()])
        .unwrap();
    source
        .update_collection(&[1, shot], "Season 1", true)
        .unwrap();
    source.set_clip_trashed(shot, true).unwrap();
    let video = f.source.sessions_dir().join("session-12345.mp4");
    fs::write(&video, VIDEO).unwrap();
    let session = source
        .start_session(Some("Test"), "session", 500, "private-scratch", 10)
        .unwrap();
    source
        .end_session(session, 1500, video.to_str(), VIDEO.len() as i64, 900)
        .unwrap();
    source.set_session_favourite(session, true).unwrap();
    let buffer = source
        .start_session(None, "buffer", 600, "private-buffer", 0)
        .unwrap();
    source.end_session(buffer, 1000, None, 0, 0).unwrap();
    source
        .conn
        .execute("UPDATE clips SET session_id = ?1 WHERE id = 1", [session])
        .unwrap();
    source
        .insert_event(&NewEvent {
            session_id: Some(session),
            clip_id: Some(1),
            at_ms: 25,
            kind: "goal".into(),
            payload: Some(r#"{"game":"rocket_league"}"#.into()),
        })
        .unwrap();
    source
        .edit_review_markers(
            session,
            500,
            &[
                Mark {
                    kind: "bookmark",
                    offset_ms: 400,
                    confidence: None,
                },
                Mark {
                    kind: "kill",
                    offset_ms: 450,
                    confidence: Some(96),
                },
            ],
            &[],
        )
        .unwrap();
    source
        .conn
        .execute(
            "INSERT INTO pending_deletes(target,path,queued_at)
        VALUES ('clip_file','private-tombstone',0)",
            [],
        )
        .unwrap();
    fs::write(f.source.clips_dir().join("config.toml"), "secret").unwrap();

    let summary = f.save().unwrap();
    assert_eq!(
        summary,
        Summary {
            clips: 1,
            screenshots: 1,
            events: 3,
            sessions: 2,
            session_files: 1,
            bytes: (VIDEO.len() * 2 + IMAGE.len()) as u64
        }
    );
    let text = fs::read_to_string(f.backup.join(MANIFEST)).unwrap();
    assert!(
        !text.contains("private-") && !text.contains("original.mp4") && !text.contains("secret")
    );
    assert_eq!(fs::read_dir(&f.backup).unwrap().count(), 4);
    let restored = store();
    fs::create_dir(f.target.clips_dir()).unwrap();
    let existing = f.target.clips_dir().join("clip-1.mp4");
    fs::write(&existing, b"unindexed").unwrap();
    let mut previous = 0;
    let mut finished = false;
    assert_eq!(
        restore(&restored, &f.target, &f.backup, |done, total| {
            assert!(!finished && done >= previous && done <= total);
            previous = done;
            finished = done == total;
            true
        })
        .unwrap(),
        summary
    );
    assert!(finished);
    assert_eq!(fs::read(existing).unwrap(), b"unindexed");
    assert_eq!(
        source.list_events().unwrap(),
        restored.list_events().unwrap()
    );
    assert_eq!(
        source.clip_organization().unwrap(),
        restored.clip_organization().unwrap()
    );
    assert_eq!(
        restored
            .conn
            .query_row("SELECT session_id FROM clips WHERE id = 1", [], |row| row
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        session
    );
    assert_eq!(
        restored
            .conn
            .query_row("SELECT count(*) FROM pending_deletes", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    for mut clip in source.list_clips().unwrap() {
        let copy = restored.get_clip(clip.id).unwrap().unwrap();
        assert_eq!(copy.path.parent(), Some(f.target.clips_dir()));
        assert_eq!(fs::read(&copy.path).unwrap(), fs::read(&clip.path).unwrap());
        clip.path = copy.path.clone();
        assert_eq!(clip, copy);
    }
    for mut old in source.list_sessions().unwrap() {
        let new = restored.get_session(old.id).unwrap().unwrap();
        f.target
            .check_session_dir(Path::new(&new.scratch_dir))
            .unwrap();
        assert_eq!(old.final_path.is_some(), new.final_path.is_some());
        if let Some(path) = &new.final_path {
            assert_eq!(fs::read(path).unwrap(), VIDEO);
            assert!(f.target.admit(Target::SessionFile, Path::new(path)).is_ok());
        }
        old.scratch_dir = new.scratch_dir.clone();
        old.final_path = new.final_path.clone();
        assert_eq!(old, new);
    }
    assert_eq!(
        restored
            .edit_review_markers(session, 500, &[], &[2, 3])
            .unwrap(),
        2
    );
    assert!(restore(&restored, &f.target, &f.backup, |_, _| true).is_err());
}

#[test]
fn restore_keeps_detached_history_and_order_across_event_id_collisions() {
    let f = fixture();
    let target = fixture();
    let record = |store: &Store, kind: &str| {
        store
            .insert_event(&NewEvent {
                session_id: None,
                clip_id: Some(1),
                at_ms: 20,
                kind: kind.into(),
                payload: None,
            })
            .unwrap()
    };
    // Permanently deleting the final recording leaves the history in place.
    assert_eq!(record(&target.store, "bookmark"), 1);
    target.store.delete_clip_returning_path(1).unwrap().unwrap();
    let history = target.store.list_events().unwrap();
    assert_eq!(history[0].clip_id, None);
    for kind in ["kill", "assist", "death"] {
        record(&f.store, kind);
    }
    f.store
        .conn
        .execute("UPDATE events SET id=7 WHERE id=3", [])
        .unwrap();
    f.save().unwrap();
    // The ordering guarantee must not rely on the archive's JSON array order.
    let mut archived = read_manifest(&f.backup).unwrap();
    archived.events.reverse();
    fs::write(
        f.backup.join(MANIFEST),
        serde_json::to_vec(&archived).unwrap(),
    )
    .unwrap();

    let error = restore(&target.store, &f.target, &f.backup, |done, total| {
        done != total
    })
    .unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error:#}");
    assert_eq!(target.store.list_events().unwrap(), history);
    assert!(target.store.list_clips().unwrap().is_empty());
    assert!(!f.target.clips_dir().exists());

    let report = restore(&target.store, &f.target, &f.backup, |_, _| true).unwrap();
    assert_eq!(report.events, 3);
    let combined = target.store.list_events().unwrap();
    assert_eq!(combined[0], history[0]);
    let mut expected = f.store.list_events().unwrap();
    expected[0].id = 2;
    expected[1].id = 3;
    assert_eq!(&combined[1..], expected);

    let second = f.backup.with_extension("second");
    backup(&target.store, &f.target, &second, |_, _| true).unwrap();
    let fresh = store();
    restore(&fresh, &target.target, &second, |_, _| true).unwrap();
    assert_eq!(fresh.list_events().unwrap(), combined);
}

#[test]
fn dangling_event_references_must_not_reattach_to_restored_recordings() {
    let f = fixture();
    f.save().unwrap();
    for (clip, session) in [(Some(1), None), (None, Some(1))] {
        let target = store();
        target
            .conn
            .pragma_update(None, "foreign_keys", false)
            .unwrap();
        target
            .insert_event(&NewEvent {
                session_id: session,
                clip_id: clip,
                kind: "kill".into(),
                at_ms: 10,
                payload: None,
            })
            .unwrap();
        target
            .conn
            .pragma_update(None, "foreign_keys", true)
            .unwrap();
        assert!(restore(&target, &f.target, &f.backup, |_, _| true).is_err());
        assert!(!f.target.clips_dir().exists());
        assert!(target.list_clips().unwrap().is_empty());
    }
}

#[test]
fn rejects_metadata_with_paths_unknown_fields_missing_links_or_unsafe_values() {
    let f = fixture();
    f.save().unwrap();
    let manifest = f.backup.join(MANIFEST);
    let original: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let target = store();
    for (field, value) in [
        ("path", json!("../../escape.mp4")),
        ("session_id", json!(42)),
        ("kind", json!("playlist")),
        ("id", json!(-2)),
        ("id", json!(MAX_NUMBER)),
        ("tags", json!(["double", "double"])),
        ("title", json!("broken\nname")),
        ("collections", json!([""])),
        ("codec", json!("weird/path")),
        ("duration_ms", json!(0)),
    ] {
        let mut bad = original.clone();
        bad["clips"][0][field] = value;
        fs::write(&manifest, bad.to_string()).unwrap();
        assert!(
            restore(&target, &f.target, &f.backup, |_, _| true).is_err(),
            "{field}"
        );
    }
    for field in ["version", "sql", "clips"] {
        let mut bad = original.clone();
        bad[field] = match field {
            "version" => json!(2),
            "clips" => json!([original["clips"][0], original["clips"][0]]),
            _ => json!("DELETE FROM clips"),
        };
        fs::write(&manifest, bad.to_string()).unwrap();
        assert!(
            restore(&target, &f.target, &f.backup, |_, _| true).is_err(),
            "{field}"
        );
    }
    let marker = json!({"id": 1, "clip_id": 1, "kind": "kill", "at_ms": 10});
    for events in [
        json!([marker, marker]),
        json!([{"id": 0, "kind": "kill", "at_ms": 10}]),
        json!([{"id": MAX_NUMBER, "kind": "kill", "at_ms": 10}]),
        json!([{"id": MAX_NUMBER + 1, "kind": "kill", "at_ms": 10}]),
        json!([{"id": 1, "clip_id": 99, "kind": "kill", "at_ms": 10}]),
        json!([{"id": 1, "session_id": 1, "kind": "kill", "at_ms": 10}]),
    ] {
        let mut bad = original.clone();
        bad["events"] = events;
        fs::write(&manifest, bad.to_string()).unwrap();
        assert!(restore(&target, &f.target, &f.backup, |_, _| true).is_err());
        assert!(target.list_events().unwrap().is_empty());
    }
    require_empty(&target).unwrap();
    assert!(!f.target.clips_dir().exists());
}

#[test]
fn rejects_damaged_media_even_when_the_length_and_header_match() {
    let f = fixture();
    f.save().unwrap();
    let target = store();
    let media = f.backup.join("clip-1.mp4");
    let mut damaged = VIDEO.to_vec();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&media, damaged).unwrap();
    let error = restore(&target, &f.target, &f.backup, |_, _| true).unwrap_err();
    assert!(error.to_string().contains("SHA-256"), "{error:#}");
    assert!(!f.target.clips_dir().exists());
    for bytes in [b"too short".as_slice(), &vec![b'X'; VIDEO.len()]] {
        fs::write(&media, bytes).unwrap();
        assert!(restore(&target, &f.target, &f.backup, |_, _| true).is_err());
    }
    require_empty(&target).unwrap();
}

#[test]
fn cancellation_rolls_back_even_when_all_rows_have_been_inserted() {
    let f = fixture();
    assert!(backup(&f.store, &f.source, &f.backup, |done, _| done == 0).is_err());
    assert!(!f.backup.exists());
    f.save().unwrap();
    let target = store();
    for cancel_at in [0, 1, 2] {
        let error = restore(
            &target,
            &f.target,
            &f.backup,
            |done, total| match cancel_at {
                0 => false,
                1 => done == 0,
                _ => done != total,
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"), "{error:#}");
        require_empty(&target).unwrap();
        assert!(!f.target.clips_dir().exists() && !f.target.sessions_dir().exists());
    }
}

#[test]
fn empty_library_is_checked_again_after_copying_including_queued_deletions() {
    let f = fixture();
    f.save().unwrap();
    let target = store();
    let mut changed = false;
    let result = restore(&target, &f.target, &f.backup, |done, _| {
        if done > 0 && !changed {
            target
                .conn
                .execute(
                    "INSERT INTO pending_deletes(target,path,queued_at)
                VALUES ('clip_file','existing.mp4',0)",
                    [],
                )
                .unwrap();
            changed = true;
        }
        true
    });
    assert!(changed && result.is_err());
    assert!(target.list_clips().unwrap().is_empty());
    assert!(require_empty(&target).is_err());
    assert!(!f.target.clips_dir().exists());
}

#[test]
#[cfg(unix)] // Windows denies concurrent writers on the open source handle.
fn a_same_length_edit_between_chunks_cannot_produce_a_mixed_backup() {
    let f = fixture();
    let path = f.store.get_clip(1).unwrap().unwrap().path;
    let mut bytes = VIDEO.to_vec();
    bytes.resize(CHUNK + 1, 0);
    fs::write(&path, &bytes).unwrap();
    f.store
        .conn
        .execute("UPDATE clips SET size_bytes=?1", [bytes.len() as i64])
        .unwrap();
    let mut edited = false;
    let result = backup(&f.store, &f.source, &f.backup, |done, _| {
        if done > 0 && !edited {
            bytes[100] = 1;
            bytes[CHUNK] = 1;
            fs::write(&path, &bytes).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            edited = true;
        }
        true
    });
    assert!(edited && result.is_err());
    assert!(!f.backup.exists());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn replacement_during_publication_never_becomes_a_verified_recording() {
    let f = fixture();
    f.save().unwrap();
    let target = store();
    let mut replacement = None;
    let result = restore(&target, &f.target, &f.backup, |done, total| {
        if done == total {
            let file = f
                .target
                .clips_dir()
                .read_dir()
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::rename(&file, file.with_extension("prior")).unwrap();
            fs::write(&file, VIDEO).unwrap();
            replacement = Some(file);
        }
        true
    });
    assert!(result.is_err());
    require_empty(&target).unwrap();
    assert_eq!(fs::read(replacement.unwrap()).unwrap(), VIDEO);
}

#[test]
fn rollback_leaves_a_completed_copy_edited_in_place() {
    let f = fixture();
    let output = f.backup.join("clip-1.mp4");
    let error = backup(&f.store, &f.source, &f.backup, |done, total| {
        if done == total {
            fs::write(&output, b"user edit").unwrap();
            return false;
        }
        true
    })
    .unwrap_err();
    assert!(error.to_string().contains("cancelled"));
    assert_eq!(fs::read(output).unwrap(), b"user edit");
    assert!(!f.backup.join(MANIFEST).exists());
}

#[test]
fn existing_files_roots_and_unverified_rollback_paths_are_never_removed() {
    let f = fixture();
    fs::create_dir(&f.backup).unwrap();
    let user = f.backup.join("untouched.txt");
    fs::write(&user, b"keep").unwrap();
    assert!(f.save().is_err());
    assert_eq!(fs::read(&user).unwrap(), b"keep");
    assert!(backup(
        &f.store,
        &f.source,
        &f.source.clips_dir().join("inside"),
        |_, _| true
    )
    .is_err());
    assert!(local::create_file(&user).is_err());
    let mut progress = |_, _| true;
    let mut transfer = Transfer::new(1, &mut progress);
    let own_dir = f.backup.join("new");
    let own_file = own_dir.join("recording.mp4");
    transfer.mkdir(&own_dir).unwrap();
    transfer.create(&own_file, 1).unwrap();
    fs::rename(&own_file, own_dir.join("staged.mp4")).unwrap();
    fs::write(&own_file, b"user replacement").unwrap();
    assert!(transfer.verify().is_err());
    drop(transfer);
    assert_eq!(fs::read(own_file).unwrap(), b"user replacement");
    assert!(own_dir.join("staged.mp4").exists());
    assert!(check_space(2, 3).is_err());
}

#[test]
fn rejects_aliases_remote_paths_and_unsupported_media_sources() {
    let f = fixture();
    let clip = f.store.get_clip(1).unwrap().unwrap().path;
    assert!(open_local_file(&clip).is_ok());
    // PathBuf::join normalizes ".." away under a Windows verbatim prefix.
    // Preserve the untrusted input exactly as it could appear in the index.
    let mut traversal = f.source.clips_dir().as_os_str().to_os_string();
    let sep = std::path::MAIN_SEPARATOR;
    traversal.push(format!("{sep}..{sep}clips{sep}original.mp4"));
    for path in [
        PathBuf::from("relative.mp4"),
        PathBuf::from("//server/share/file"),
        PathBuf::from(r"\\server\share\file"),
        PathBuf::from(traversal),
        f.source.clips_dir().join("video.mp4:secret"),
    ] {
        assert!(!is_local_path(&path), "{path:?}");
        assert!(open_local_file(&path).is_err());
    }
    let alias = f.source.clips_dir().join("hardlink.mp4");
    fs::hard_link(&clip, &alias).unwrap();
    assert!(open_local_file(&clip).is_err());
    assert!(f.save().is_err());
    assert!(!f.backup.exists());

    let outside = f.backup.with_extension("mp4");
    fs::write(&outside, VIDEO).unwrap();
    f.store
        .conn
        .execute("UPDATE clips SET path = ?1", [db_path(&outside).unwrap()])
        .unwrap();
    assert!(f.save().is_err());
    assert!(!f.backup.exists());
}

#[cfg(unix)]
#[test]
fn no_links_through_source_destination_manifest_or_recording() {
    use std::os::unix::fs::symlink;
    let f = fixture();
    let clip = f.store.get_clip(1).unwrap().unwrap().path;
    let link = f.source.clips_dir().join("linked.mp4");
    symlink(&clip, &link).unwrap();
    assert!(open_local_file(&link).is_err());
    let linked_folder = f.backup.with_extension("alias");
    symlink(f.source.clips_dir(), &linked_folder).unwrap();
    assert!(!is_local_path(&linked_folder.join("original.mp4")));
    assert!(backup(
        &f.store,
        &f.source,
        &linked_folder.join("backup"),
        |_, _| true
    )
    .is_err());

    f.save().unwrap();
    let target = store();
    let media = f.backup.join("clip-1.mp4");
    fs::rename(&media, f.backup.join("moved.mp4")).unwrap();
    symlink(&clip, &media).unwrap();
    assert!(restore(&target, &f.target, &f.backup, |_, _| true).is_err());
    let manifest = f.backup.join(MANIFEST);
    fs::rename(&manifest, f.backup.join("other.json")).unwrap();
    symlink(f.backup.join("other.json"), &manifest).unwrap();
    assert!(read_manifest(&f.backup).is_err());
    require_empty(&target).unwrap();
}

#[test]
fn blocks_running_sessions_and_private_event_payloads_without_writing_anything() {
    let f = fixture();
    let id = f
        .store
        .start_session(None, "session", 500, "running", 0)
        .unwrap();
    assert!(f.save().is_err());
    f.store.end_session(id, 900, None, 0, 0).unwrap();
    f.store
        .insert_event(&NewEvent {
            session_id: Some(id),
            clip_id: None,
            at_ms: 20,
            kind: "goal".into(),
            payload: Some(r#"{"detail":[{"auth":{"token":"private"}}]}"#.into()),
        })
        .unwrap();
    assert!(f.save().is_err());
    assert!(!f.backup.exists());
}

#[test]
fn accepts_ordinary_scoreboards_and_rejects_unexpected_envelopes() {
    for detail in [
        r#"{"source":"lol","event":"GameEnd","scoreboard":[{"name":"Guest","is_local":true,"ward_score":1.2}]}"#,
        r#"{"source":"gsi","generation":1,"final_scoreboard":{"round":7,"kills":1,"steamid":"0"}}"#,
        r#"{"game":"rocket_league","interrupted":true}"#,
        r#"{"source":"replayed_visual","confidence":99}"#,
        r#"{"killer":"Guest: \"King\"\\:","scoreboard":[{"name":"Guest: 王"}]}"#,
    ] {
        check_payload(detail).unwrap();
    }
    for detail in [
        r#"{"game":"test","headers":{"Authorization":"private"}}"#,
        r#"{"event":{"raw":"unexpected"}}"#,
        r#"{"source":"manual","template":[]}"#,
        r#"{"killer":{"auth":"private"},"killer":"player"}"#,
        r#"{"scoreboard":[{"name":"first","na\u006de":"last"}]}"#,
        "not JSON",
    ] {
        assert!(check_payload(detail).is_err());
    }
}

#[test]
fn oversize_manifests_are_rejected_before_copying_or_indexing() {
    let f = fixture();
    fs::create_dir(&f.backup).unwrap();
    fs::File::create_new(f.backup.join(MANIFEST))
        .unwrap()
        .set_len(MAX_MANIFEST + 1)
        .unwrap();
    let target = store();
    let error = restore(&target, &f.target, &f.backup, |_, _| true).unwrap_err();
    assert!(error.to_string().contains("too large"));
    assert!(!f.target.clips_dir().exists());
    require_empty(&target).unwrap();
}
