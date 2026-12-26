use super::fixture::private_data;
use super::*;

fn journal(data: &Path, text: &str) -> PathBuf {
    let dir = prepare_gpu_recovery_dir(data).unwrap();
    let temp = tempfile::NamedTempFile::new_in(&dir).unwrap();
    fs::write(temp.path(), text).unwrap();
    let path = dir.join(SnapshotName::Paused.filename());
    temp.persist(&path).unwrap();
    path
}

#[test]
fn only_a_missing_journal_in_a_verified_directory_counts_as_empty() {
    let data = private_data();
    assert!(
        RecoveryStore::open(data.path())
            .unwrap()
            .records()
            .is_empty()
    );
    for body in [
        "",
        "{",
        r#"{"version":2,"paused":[]}"#,
        r#"{"version":1,"paused":[{"model_id":"","reason":"device_lost"}]}"#,
        r#"{"version":1,"paused":[{"model_id":"m","reason":"wrong"}]}"#,
        r#"{"version":1,"paused":[{"model_id":"m","reason":"device_lost"},{"model_id":"m","reason":"crash_burst"}]}"#,
    ] {
        journal(data.path(), body);
        assert!(RecoveryStore::open(data.path()).is_err(), "{body}");
    }
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_and_a_non_file_are_refused() {
    let data = private_data();
    let valid = journal(data.path(), r#"{"version":1,"paused":[]}"#);
    let alternate = data.path().join("ordinary.json");
    fs::rename(&valid, &alternate).unwrap();
    std::os::unix::fs::symlink(&alternate, &valid).unwrap();
    assert!(RecoveryStore::open(data.path()).is_err());

    fs::remove_file(&valid).unwrap();
    fs::create_dir(&valid).unwrap();
    assert!(RecoveryStore::open(data.path()).is_err());
}

#[test]
fn an_ambiguous_clear_stays_paused_and_does_not_block_another_write() {
    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
    let mut failed = false;
    store.after_install = Some(Box::new(move |name, records| {
        if !failed && name == SnapshotName::Paused && !records.contains_key("a") {
            failed = true;
            return Err(io::Error::other("synthetic post-replacement sync failure"));
        }
        Ok(())
    }));
    assert!(store.clear("a", || false).is_err());
    assert!(
        !store.paused.contains_key("a"),
        "the replacement is already visible"
    );
    let reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(
        reopened.records().get("a"),
        Some(&RecoveryPause::DeviceLost)
    );

    store.pause("b".into(), RecoveryPause::CrashBurst).unwrap();
    let reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(
        reopened.records().get("a"),
        Some(&RecoveryPause::DeviceLost)
    );
    assert_eq!(
        reopened.records().get("b"),
        Some(&RecoveryPause::CrashBurst)
    );

    store.clear("a", || false).unwrap();
    let reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(
        reopened.records(),
        BTreeMap::from([("b".into(), RecoveryPause::CrashBurst)])
    );
}

#[test]
fn syncing_a_committed_clear_can_fail_without_reinterpreting_it_as_a_failed_clear() {
    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
    let tested = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ran = tested.clone();
    store.boundary = Some(Box::new(move |boundary| {
        if boundary == Boundary::SyncClearRemoval {
            ran.store(true, std::sync::atomic::Ordering::Relaxed);
            return Err(io::Error::other("synthetic final sync failure"));
        }
        Ok(())
    }));
    store.clear("a", || false).unwrap();
    assert!(tested.load(std::sync::atomic::Ordering::Relaxed));
    assert!(
        RecoveryStore::open(data.path())
            .unwrap()
            .records()
            .is_empty()
    );
}

#[test]
fn a_cancelled_clear_leaves_its_intent_as_a_pause() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = Arc::clone(&cancelled);
    store.after_install = Some(Box::new(move |name, records| {
        if name == SnapshotName::Paused && records.is_empty() {
            cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    }));
    let error = store
        .clear("a", || cancelled.load(Ordering::Relaxed))
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(
        RecoveryStore::open(data.path()).unwrap().records().get("a"),
        Some(&RecoveryPause::DeviceLost)
    );
}

#[cfg(windows)]
#[test]
fn only_an_account_that_can_change_the_journal_makes_it_unusable() {
    use super::fixture::{CAPABILITY, MODIFY, OTHER_ACCOUNT, grant};

    for (sid, rights, usable) in [
        (CAPABILITY, "FA", true),
        (OTHER_ACCOUNT, "FRFX", true),
        (OTHER_ACCOUNT, MODIFY, false),
        (OTHER_ACCOUNT, "FA", false),
    ] {
        // On a folder above the data folder, which inherits it.
        let above = private_data();
        grant(above.path(), sid, rights);
        let data = above.path().join("data");
        fs::create_dir(&data).unwrap();
        let opened = RecoveryStore::open(&data);
        assert_eq!(opened.is_ok(), usable, "above: {sid} {rights}");
        if let Ok(mut store) = opened {
            store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
            let reopened = RecoveryStore::open(&data).unwrap();
            assert!(reopened.records().contains_key("a"), "{sid} {rights}");
        } else {
            assert!(!data.join(GPU_RECOVERY_DIR).exists(), "nothing was made");
        }

        // On the journal folder itself.
        let data = private_data();
        let recovery = prepare_gpu_recovery_dir(data.path()).unwrap();
        grant(&recovery, sid, rights);
        let opened = RecoveryStore::open(data.path());
        assert_eq!(opened.is_ok(), usable, "journal: {sid} {rights}");
        if let Err(error) = opened {
            assert!(error.to_string().contains(sid), "{error}");
        }
    }
}

#[test]
fn a_post_install_validation_failure_preserves_the_pause_through_later_clears() {
    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
    let mut fail_once = true;
    store.boundary = Some(Box::new(move |boundary| {
        if boundary == Boundary::VerifyReplacement(SnapshotName::Paused) && fail_once {
            fail_once = false;
            return Err(io::Error::other(
                "synthetic installed file metadata failure",
            ));
        }
        Ok(())
    }));

    let error = store.clear("a", || false).unwrap_err();
    assert_eq!(
        error.to_string(),
        "synthetic installed file metadata failure"
    );
    assert!(
        store.paused.is_empty(),
        "the installed primary no longer contains the pause"
    );
    let expected = BTreeMap::from([("a".into(), RecoveryPause::DeviceLost)]);
    assert_eq!(store.records(), expected);
    assert_eq!(
        RecoveryStore::open(data.path()).unwrap().records(),
        expected
    );

    store.pause("b".into(), RecoveryPause::CrashBurst).unwrap();
    store.clear("b", || false).unwrap();
    assert!(
        store.clearing.is_empty(),
        "the later clear commits independently"
    );
    assert_eq!(store.records(), expected);
    assert_eq!(
        RecoveryStore::open(data.path()).unwrap().records(),
        expected
    );
}

#[test]
fn a_failed_intent_promotion_survives_reopen_and_an_independent_clear() {
    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    let first_pause = BTreeMap::from([("first".into(), RecoveryPause::DeviceLost)]);
    let second_pause = BTreeMap::from([("second".into(), RecoveryPause::CrashBurst)]);
    let mut both = first_pause.clone();
    both.extend(second_pause.clone());
    store
        .pause("first".into(), RecoveryPause::DeviceLost)
        .unwrap();
    store
        .pause("second".into(), RecoveryPause::CrashBurst)
        .unwrap();

    store.boundary = Some(Box::new(|boundary| {
        if boundary == Boundary::VerifyReplacement(SnapshotName::Paused) {
            return Err(io::Error::other("synthetic first clear validation failure"));
        }
        Ok(())
    }));
    let error = store.clear("first", || false).unwrap_err();
    assert_eq!(
        error.to_string(),
        "synthetic first clear validation failure"
    );
    let mut reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(reopened.paused, second_pause);
    assert_eq!(reopened.clearing, first_pause);
    assert_eq!(reopened.records(), both);

    reopened.after_install = Some(Box::new(|name, records| {
        if name == SnapshotName::Paused
            && records.contains_key("first")
            && records.contains_key("second")
        {
            return Err(io::Error::other(
                "synthetic outstanding intent promotion sync failure",
            ));
        }
        Ok(())
    }));
    let error = reopened.clear("second", || false).unwrap_err();
    assert_eq!(
        error.to_string(),
        "synthetic outstanding intent promotion sync failure"
    );
    assert_eq!(reopened.paused, both);
    assert_eq!(reopened.clearing, first_pause);

    let mut reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(reopened.records(), both);
    assert_eq!(reopened.clearing, first_pause);
    reopened.clear("second", || false).unwrap();
    let reopened = RecoveryStore::open(data.path()).unwrap();
    assert_eq!(reopened.paused, first_pause);
    assert!(reopened.clearing.is_empty());
}
