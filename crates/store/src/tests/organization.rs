use super::*;

#[test]
fn v8_backs_up_v7_and_rolls_back_both_tables_if_the_second_create_fails() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("replayed.db");
    let s = Store::open(&db).unwrap();
    s.migrate().unwrap();
    let id = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    s.set_clip_tags(id, &["keep".into()]).unwrap();
    let original = s.get_clip(id).unwrap();
    s.conn
        .execute_batch(
            "DROP TABLE clip_collections; DROP TABLE clip_trash; PRAGMA user_version = 7;
             CREATE INDEX clip_collections ON clips(path);",
        )
        .unwrap();
    assert!(
        s.migrate().is_err(),
        "the index name blocks the second table"
    );
    assert_eq!(s.schema_version().unwrap(), 7);
    assert!(!column_exists(&s.conn, "clip_trash", "clip_id").unwrap());
    assert_eq!(s.get_clip(id).unwrap(), original);

    s.conn.execute_batch("DROP INDEX clip_collections").unwrap();
    s.migrate().unwrap();
    assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    assert_eq!(s.get_clip(id).unwrap(), original);
    assert!(s.clip_organization().unwrap().is_empty());
    s.update_collection(&[id], "Saved", true).unwrap();
    s.set_clip_trashed(id, true).unwrap();

    let backup = Store::open(&dir.path().join("replayed.db.v7.bak")).unwrap();
    assert_eq!(backup.schema_version().unwrap(), 7);
    assert_eq!(backup.get_clip(id).unwrap(), original);
    assert!(!column_exists(&backup.conn, "clip_trash", "clip_id").unwrap());
    assert!(!column_exists(&backup.conn, "clip_collections", "clip_id").unwrap());
}

#[test]
fn trash_is_reversible_and_storage_still_sees_and_protects_the_originals() {
    let s = Store::open_in_memory().unwrap();
    s.migrate().unwrap();
    let clip = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    let shot = s
        .insert_screenshot(&NewScreenshot {
            path: "/clips/b.png".into(),
            size_bytes: 50,
        })
        .unwrap();
    s.insert_event(&an_event("kill", 42, Some(clip))).unwrap();
    s.set_clip_tags(clip, &["ace".into()]).unwrap();
    s.set_favourite(clip, true).unwrap();
    let originals = s.list_clips().unwrap();
    let events = s.events_for_clip(clip).unwrap();
    s.update_collection(&[clip], "Keep", true).unwrap();
    s.set_clip_trashed(clip, true).unwrap();
    s.set_clip_trashed(shot, true).unwrap();
    let trash = s.clip_organization().unwrap();
    assert_eq!(trash.len(), 2);
    assert!(trash.iter().all(|item| item.trashed_at_ms.unwrap() > 0));
    assert_eq!(trash[0].collections, ["Keep"]);
    assert!(trash[1].collections.is_empty());
    // Pin the timestamp to distinguish a retry from two clicks within the same millisecond.
    s.conn
        .execute("UPDATE clip_trash SET trashed_at_ms = 10", [])
        .unwrap();
    s.set_clip_trashed(clip, true).unwrap();
    assert_eq!(s.clip_organization().unwrap()[0].trashed_at_ms, Some(10));
    assert_eq!(s.list_clips().unwrap(), originals);
    for original in &originals {
        assert_eq!(s.get_clip(original.id).unwrap().as_ref(), Some(original));
        assert!(s.path_is_indexed(Target::ClipFile, &original.path).unwrap());
    }
    assert_eq!(s.total_bytes().unwrap(), 51);
    let created = s.get_clip(clip).unwrap().unwrap().created_at_ms;
    assert_eq!(s.evict_clip(clip, created).unwrap(), Eviction::Protected);
    assert!(s.pending_deletes().unwrap().is_empty());
    assert_eq!(s.events_for_clip(clip).unwrap(), events);

    for id in [clip, shot] {
        s.set_clip_trashed(id, false).unwrap();
        s.set_clip_trashed(id, false).unwrap();
    }
    assert_eq!(s.list_clips().unwrap(), originals);
    assert_eq!(s.events_for_clip(clip).unwrap(), events);
    assert_eq!(
        s.clip_organization().unwrap(),
        [ClipOrganization {
            id: clip,
            trashed_at_ms: None,
            collections: vec!["Keep".into()],
        }]
    );
    assert!(s.set_clip_trashed(99, true).is_err());
    assert!(s.set_clip_trashed(99, false).is_err());
}

#[test]
fn collection_names_are_exact_and_memberships_are_sets() {
    let s = Store::open_in_memory().unwrap();
    s.migrate().unwrap();
    let clip = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    let shot = s
        .insert_screenshot(&NewScreenshot {
            path: "/clips/b.png".into(),
            size_bytes: 10,
        })
        .unwrap();
    let ids = [shot, clip];
    let longest = "猫".repeat(MAX_COLLECTION_NAME_CHARS);
    for name in [
        &longest[..],
        "  best  plays  ",
        "best  plays",
        "Best  Plays",
    ] {
        s.update_collection(&ids, name, true).unwrap();
    }
    let rows = s.clip_organization().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].id, rows[1].id), (clip, shot));
    for row in rows {
        assert_eq!(row.collections, ["Best  Plays", "best  plays", &longest]);
    }
    s.update_collection(&ids, "best  plays", false).unwrap();
    assert_eq!(
        s.clip_organization().unwrap()[0].collections,
        ["Best  Plays", &longest]
    );
    for name in ["best  plays", " Best  Plays ", &longest] {
        s.update_collection(&ids, name, false).unwrap();
    }
    assert!(s.clip_organization().unwrap().is_empty());
}

#[test]
fn invalid_or_stale_selections_roll_back_the_whole_collection_edit() {
    let s = Store::open_in_memory().unwrap();
    s.migrate().unwrap();
    let a = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    let b = s.insert_clip(&new_clip("/clips/b.mp4")).unwrap();
    s.update_collection(&[a, b], "Keep", true).unwrap();
    s.set_clip_trashed(b, true).unwrap();
    let before = s.clip_organization().unwrap();
    for name in [
        "",
        "  ",
        "a\0b",
        "\tname",
        "a\nb",
        &"猫".repeat(MAX_COLLECTION_NAME_CHARS + 1),
    ] {
        assert!(s.update_collection(&[a], name, true).is_err());
    }
    for ids in [&[][..], &[a, a], &[a, b], &[a, 999], &[0], &[-1]] {
        assert!(s.update_collection(ids, "New", true).is_err());
        assert!(s.update_collection(ids, "Keep", false).is_err());
    }
    // All ids are valid so the only rejection here is the batch bound.
    let too_many: Vec<_> = (0..=MAX_COLLECTION_BATCH)
        .map(|i| {
            s.insert_clip(&new_clip(&format!("/clips/{i}.mp4")))
                .unwrap()
        })
        .collect();
    assert!(s.update_collection(&too_many, "New", true).is_err());
    assert_eq!(s.clip_organization().unwrap(), before);
    s.update_collection(&too_many[..MAX_COLLECTION_BATCH], "New", true)
        .unwrap();
    assert_eq!(
        s.clip_organization().unwrap().len(),
        before.len() + MAX_COLLECTION_BATCH
    );
}

#[test]
fn a_pending_permanent_delete_observes_a_restore_that_held_the_write_lock_first() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("replayed.db");
    let s = Store::open(&db).unwrap();
    s.migrate().unwrap();
    let id = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    s.insert_event(&an_event("kill", 42, Some(id))).unwrap();
    s.set_clip_trashed(id, true).unwrap();
    let stale = Store::open(&db).unwrap();
    let restore = s.immediate_tx().unwrap();
    restore
        .execute("DELETE FROM clip_trash WHERE clip_id = ?1", [id])
        .unwrap();
    assert!(stale.clip_organization().unwrap()[0]
        .trashed_at_ms
        .is_some());
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(stale.delete_trashed_clip_returning_path(id))
            .unwrap();
    });
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(100)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    restore.commit().unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
        None
    );
    worker.join().unwrap();
    assert!(s.get_clip(id).unwrap().is_some());
    assert_eq!(s.events_for_clip(id).unwrap().len(), 1);
}

#[test]
fn permanent_delete_respects_shared_paths_and_detaches_events_only_on_success() {
    let s = Store::open_in_memory().unwrap();
    s.migrate().unwrap();
    let path = "/clips/shared.mp4";
    let session = ended_session(&s, SESSION_MODE_SESSION, "/scratch", Some(path));
    let id = s.insert_clip(&new_clip(path)).unwrap();
    s.insert_event(&an_event("kill", 42, Some(id))).unwrap();
    s.set_clip_tags(id, &["ace".into()]).unwrap();
    s.update_collection(&[id], "Keep", true).unwrap();
    s.set_clip_trashed(id, true).unwrap();
    let metadata = s.clip_organization().unwrap();
    assert!(s.delete_trashed_clip_returning_path(id).is_err());
    assert_eq!(s.clip_organization().unwrap(), metadata);
    assert_eq!(s.events_for_clip(id).unwrap().len(), 1);
    assert_eq!(s.get_clip(id).unwrap().unwrap().tags, ["ace"]);
    assert!(s
        .delete_session_returning_paths(session)
        .unwrap()
        .unwrap()
        .final_path
        .is_none());
    assert_eq!(
        s.delete_trashed_clip_returning_path(id).unwrap().as_deref(),
        Some(path)
    );
    assert_eq!(s.delete_trashed_clip_returning_path(id).unwrap(), None);
    assert_eq!(s.list_events().unwrap()[0].clip_id, None);
    assert!(s.clip_organization().unwrap().is_empty());
}

#[test]
fn reused_ids_inherit_nothing_after_cleanup_or_manual_delete_on_a_fresh_connection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("replayed.db");
    let s = Store::open(&db).unwrap();
    s.migrate().unwrap();
    // Like a desktop command, a new connection opens the current schema without migrating.
    let writer = Store::open(&db).unwrap();
    let id = s.insert_clip(&new_clip("/clips/a.mp4")).unwrap();
    for (index, replacement) in ["/clips/b.mp4", "/clips/c.mp4"].iter().enumerate() {
        s.update_collection(&[id], "Old", true).unwrap();
        s.set_clip_trashed(id, true).unwrap();
        if index == 0 {
            let created = s.get_clip(id).unwrap().unwrap().created_at_ms;
            assert!(matches!(
                writer.evict_clip(id, created).unwrap(),
                Eviction::Evicted(_)
            ));
        } else {
            assert!(writer.delete_clip_returning_path(id).unwrap().is_some());
        }
        assert_eq!(s.insert_clip(&new_clip(replacement)).unwrap(), id);
        assert!(s.clip_organization().unwrap().is_empty());
        assert_eq!(writer.delete_trashed_clip_returning_path(id).unwrap(), None);
    }
}
