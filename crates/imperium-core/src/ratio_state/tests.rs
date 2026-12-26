use super::*;
use imperium_config::{LimitedSecrets, MemorySecrets};
use imperium_engine::ratio::lang::tape::hex;

/// A data folder with its secret store.
struct Fixture<S> {
    dir: tempfile::TempDir,
    secrets: Arc<S>,
}

impl<S: SecretStore + 'static> Fixture<S> {
    fn new(secrets: S) -> Fixture<S> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sessions")).unwrap();
        Fixture {
            dir,
            secrets: Arc::new(secrets),
        }
    }

    /// The state as a daemon that starts now sees it.
    fn state(&self) -> RatioState {
        RatioState::new(
            self.dir.path(),
            Arc::clone(&self.secrets) as Arc<dyn SecretStore>,
        )
    }

    /// The files of a session: its journal, and its record unless it was deleted.
    fn session(&self, id: &str, record: bool) {
        let sessions = self.dir.path().join("sessions");
        std::fs::write(sessions.join(format!("{id}.jsonl")), "").unwrap();
        std::fs::write(sessions.join(format!("{id}.turns.jsonl")), "").unwrap();
        if record {
            std::fs::write(sessions.join(format!("{id}.meta.json")), "{}").unwrap();
        }
    }

    fn store(&self, name: &str, value: &str) {
        self.secrets
            .store(&secret(name.to_owned()).unwrap(), value)
            .unwrap();
    }

    fn holds(&self, name: &str) -> bool {
        self.secrets
            .load(&secret(name.to_owned()).unwrap())
            .unwrap()
            .is_some()
    }
}

fn head(epoch: u64) -> Head {
    Head {
        chain: "c".into(),
        epoch,
        mac: format!("{epoch:064}"),
    }
}

fn batch(agent: &str) -> Batch {
    Batch {
        agent_id: agent.into(),
        chain: "c".into(),
        epoch: 1,
        prev: "0".repeat(64),
        records: vec!["{}".into()],
        mac: "m".into(),
    }
}

#[test]
fn ids_are_encoded_injectively() {
    assert_eq!(part("root"), "root");
    assert_ne!(part("a_b"), part("a-b"));
    assert_ne!(part("A"), part("a"));
    assert_ne!(part("_61"), part("a"));
    assert!(part("a-b").starts_with('_'));
}

/// A host with no Secret Service (headless Linux) is reported as an unavailable store, so a
/// session start falls back to in-memory Ratio state; a malformed key is not.
#[test]
fn an_unavailable_store_is_told_from_a_bad_key() {
    let none = Fixture::new(imperium_config::UnavailableSecrets);
    let error = none.state().session_keys("s1").unwrap_err();
    assert!(error.is_store_unavailable() && !error.is_store_full());
    assert!(
        user_tape_key(none.secrets.as_ref())
            .unwrap_err()
            .is_store_unavailable()
    );
    let bad = Fixture::new(MemorySecrets::new());
    bad.store("imperium.ratio.key.s1", "not a key");
    assert!(
        !bad.state()
            .session_keys("s1")
            .unwrap_err()
            .is_store_unavailable()
    );
}

#[test]
fn a_session_key_is_made_once_and_read_back() {
    let f = Fixture::new(MemorySecrets::new());
    let first = f.state().session_keys("s1-abc").unwrap();
    let again = f.state().session_keys("s1-abc").unwrap();
    assert_eq!(first.redact(), again.redact());
    let other = f.state().session_keys("s2").unwrap();
    assert_ne!(first.redact(), other.redact());
    f.state().forget_session("s1-abc");
    assert_ne!(
        f.state().session_keys("s1-abc").unwrap().redact(),
        first.redact()
    );
}

/// Sessions that start together on a fresh store make the user's tape key once.
#[test]
fn the_users_tape_key_is_made_once_when_sessions_start_together() {
    let secrets = Arc::new(MemorySecrets::new());
    let keys: Vec<[u8; 32]> = (0..8)
        .map(|_| {
            let secrets = Arc::clone(&secrets);
            std::thread::spawn(move || user_tape_key(secrets.as_ref()).unwrap())
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert!(keys.iter().all(|key| *key == keys[0]), "one key: {keys:?}");
    assert_eq!(user_tape_key(secrets.as_ref()).unwrap(), keys[0]);
}

/// RatioHost stage 4 (carried from 1c): tapes name a labelled value under the user's key,
/// so the digest is the same in every session and run of that user, and differs for
/// another user (another secret store).
#[test]
fn tapes_digest_under_the_users_key_across_sessions_and_runs() {
    let f = Fixture::new(MemorySecrets::new());
    let one = f.state().session_keys("s1").unwrap();
    let two = f.state().session_keys("s2").unwrap();
    assert_eq!(one.tape(), two.tape(), "the same user's sessions");
    let user = user_tape_key(f.secrets.as_ref()).unwrap();
    let run = Keys::fresh().unwrap().1.with_user_tape(&user);
    assert_eq!(run.tape(), one.tape(), "a run's tape and a session's");
    assert_ne!(
        run.redact(),
        one.redact(),
        "the other purposes stay per session"
    );
    f.state().forget_session("s1");
    assert_eq!(f.state().session_keys("s1").unwrap().tape(), one.tape());
    let elsewhere = Fixture::new(MemorySecrets::new());
    let theirs = elsewhere.state().session_keys("s1").unwrap();
    assert_ne!(theirs.tape(), one.tape());
}

/// The batches go to a file beside the journal and the head to the sealed table; a store
/// reopened from them holds what it held, and one whose head is gone holds nothing.
#[test]
fn a_resumed_store_reads_its_batches_and_head() {
    let f = Fixture::new(MemorySecrets::new());
    let keys = f.state().session_keys("s1").unwrap();
    let journal = Arc::new(f.state().journal("s1"));
    journal.append(&batch("root")).unwrap();
    assert_eq!(journal.batches("root"), vec![batch("root")]);
    assert!(
        f.dir
            .path()
            .join("sessions/s1.agents/ratio-store.root.jsonl")
            .is_file()
    );
    journal.set_head("root", &head(1)).unwrap();
    assert_eq!(f.state().journal("s1").head("root"), Some(head(1)));
    // A store opened over it: the chain does not verify (a forged mac), so nothing.
    let (_, notice) = imperium_engine::ratio::AgentStore::open(&keys, journal, "root").unwrap();
    assert_eq!(notice.as_deref(), Some(imperium_engine::ratio::DISCARDED));
}

/// The cause of the full store (#880): the store's entries do not grow with the sessions, their
/// subagents and their turns.
#[test]
fn many_sessions_and_agents_need_two_entries() {
    let f = Fixture::new(LimitedSecrets::new(2));
    for session in 0..40 {
        let session = format!("{session:016x}");
        f.state().session_keys(&session).unwrap();
        let journal = f.state().journal(&session);
        for agent in ["root", "a-subagent-with-a-long-id-1", "agent-2"] {
            journal.set_head(agent, &head(1)).unwrap();
            journal.set_head(agent, &head(2)).unwrap();
        }
    }
    let names = f.secrets.names();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names[0].starts_with("imperium.ratio.anchor."), "{names:?}");
    assert_eq!(names[1], TAPE_KEY);
    let journal = f.state().journal(&format!("{:016x}", 7));
    assert_eq!(journal.head("a-subagent-with-a-long-id-1"), Some(head(2)));
}

/// The folder holds the key and the heads only sealed, and one session's sealed key is nothing to
/// another.
#[test]
fn the_files_hold_no_key_and_do_not_stand_in_for_each_other() {
    let f = Fixture::new(MemorySecrets::new());
    let one = f.state().session_keys("s1").unwrap();
    f.state().session_keys("s2").unwrap();
    let key = f.state().session_key_text("s1").unwrap().unwrap();
    assert_eq!(key.len(), 64);
    let file = |session: &str| f.state().agents_dir(session).join(KEY_FILE);
    let sealed = std::fs::read_to_string(file("s1")).unwrap();
    assert!(!sealed.contains(&key));
    std::fs::copy(file("s1"), file("s2")).unwrap();
    let two = f.state().session_keys("s2").unwrap();
    assert_ne!(one.redact(), two.redact());
}

/// A genuine older table put back does not bring older heads back.
#[test]
fn a_rolled_back_table_holds_no_heads() {
    let f = Fixture::new(MemorySecrets::new());
    let table = f.dir.path().join("ratio-heads.sealed");
    let journal = f.state().journal("s1");
    journal.set_head("root", &head(1)).unwrap();
    let first = std::fs::read(&table).unwrap();
    journal.set_head("root", &head(2)).unwrap();
    let second = std::fs::read(&table).unwrap();
    journal.set_head("root", &head(3)).unwrap();
    for old in [first, second] {
        std::fs::write(&table, old).unwrap();
        assert_eq!(f.state().journal("s1").head("root"), None);
    }
    // The next head is kept again.
    journal.set_head("root", &head(4)).unwrap();
    assert_eq!(f.state().journal("s1").head("root"), Some(head(4)));
}

/// A crash between the table and its anchor: the table is one version ahead, and accepted.
#[test]
fn a_table_one_version_past_its_anchor_is_accepted() {
    let f = Fixture::new(LimitedSecrets::new(10));
    let journal = f.state().journal("s1");
    journal.set_head("root", &head(1)).unwrap();
    let anchor = f.secrets.names()[0].clone();
    let anchor = secret(anchor).unwrap();
    let before = f.secrets.load(&anchor).unwrap().unwrap();
    journal.set_head("root", &head(2)).unwrap();
    f.secrets.store(&anchor, &before).unwrap();
    assert_eq!(f.state().journal("s1").head("root"), Some(head(2)));
}

/// State an older version sealed still opens: the key and heads move out of the store, the same,
/// for running and archived sessions, and the entries go.
#[test]
fn an_older_versions_entries_move_into_files_and_still_open() {
    let f = Fixture::new(LimitedSecrets::new(10));
    let key = [7u8; 32];
    let user = [9u8; 32];
    f.store(TAPE_KEY, &hex(&user));
    for session in ["s1", "s2"] {
        f.session(session, true);
        f.store(&format!("imperium.ratio.key.{session}"), &hex(&key));
        f.state()
            .journal(session)
            .append(&batch("agent-2"))
            .unwrap();
        for agent in ["root", "agent-2"] {
            let name = format!("imperium.ratio.head.{session}.{}", part(agent));
            f.store(&name, &serde_json::to_string(&head(3)).unwrap());
        }
    }
    let expected = Keys::derive(&key).with_user_tape(&user);

    // One session is opened before the entries were moved at a start.
    assert_eq!(
        f.state().session_keys("s1").unwrap().redact(),
        expected.redact()
    );
    assert_eq!(f.state().journal("s1").head("root"), Some(head(3)));
    f.state().move_legacy_entries();

    let names = f.secrets.names();
    assert_eq!(names.len(), 2, "{names:?}");
    for session in ["s1", "s2"] {
        let keys = f.state().session_keys(session).unwrap();
        assert_eq!(keys.redact(), expected.redact());
        assert_eq!(keys.tape(), expected.tape());
        for agent in ["root", "agent-2"] {
            assert_eq!(f.state().journal(session).head(agent), Some(head(3)));
        }
    }
}

/// A store that older versions filled: the entries of deleted sessions go first, so the sessions
/// that are left can move. An entry no record here explains stays: it may be another
/// installation's.
#[test]
fn only_entries_this_folder_can_account_for_are_removed() {
    let f = Fixture::new(LimitedSecrets::new(5));
    f.session("kept", true);
    f.session("deleted", false);
    let key = hex(&[7u8; 32]);
    f.store("imperium.ratio.key.kept", &key);
    f.store("imperium.ratio.key.deleted", &key);
    f.store("imperium.ratio.head.deleted.root", "{}");
    f.store("imperium.ratio.key.elsewhere", &key);
    f.store("api.openai-token", "token");
    assert!(
        user_tape_key(f.secrets.as_ref())
            .unwrap_err()
            .is_store_full()
    );

    f.state().move_legacy_entries();
    assert_eq!(
        f.secrets.names(),
        ["api.openai-token", "imperium.ratio.key.elsewhere", TAPE_KEY]
    );
    assert_eq!(
        f.state().session_keys("kept").unwrap().redact(),
        Keys::derive(&[7; 32]).redact()
    );
    // Done once: a journal without a record later on is not looked at again.
    f.session("later", false);
    f.store("imperium.ratio.key.later", &key);
    f.state().move_legacy_entries();
    assert!(f.holds("imperium.ratio.key.later"));
}

/// A store that cannot be reached at one start is seen to at the next.
#[test]
fn moving_is_tried_again_after_a_failure() {
    let f = Fixture::new(MemorySecrets::new());
    f.session("deleted", false);
    f.store("imperium.ratio.key.deleted", "k");
    RatioState::new(
        f.dir.path(),
        Arc::new(imperium_config::UnavailableSecrets) as Arc<dyn SecretStore>,
    )
    .move_legacy_entries();
    f.state().move_legacy_entries();
    assert!(!f.holds("imperium.ratio.key.deleted"));
}

/// Deleting a session removes what it and its subagents kept, in both places, and nothing of
/// another session.
#[test]
fn a_deleted_session_leaves_nothing() {
    let f = Fixture::new(LimitedSecrets::new(10));
    for session in ["s1", "s2"] {
        f.state().session_keys(session).unwrap();
        for agent in ["root", "agent-2"] {
            let journal = f.state().journal(session);
            journal.append(&batch(agent)).unwrap();
            journal.set_head(agent, &head(1)).unwrap();
        }
    }
    let legacy = format!("imperium.ratio.head.s1.{}", part("agent-2"));
    f.store(&legacy, "{}");
    f.store("imperium.ratio.key.s1", "k");

    f.state().forget_session("s1");
    assert_eq!(f.secrets.names().len(), 2, "{:?}", f.secrets.names());
    assert!(!f.state().agents_dir("s1").join(KEY_FILE).exists());
    for agent in ["root", "agent-2"] {
        assert_eq!(f.state().journal("s1").head(agent), None);
        assert_eq!(f.state().journal("s2").head(agent), Some(head(1)));
    }
}

/// A store with no room for the anchor: the first failure is told, the next ones are not, nor
/// after a restart, where the unsaved batches are no surprise; and it is saved once there is room.
#[test]
fn a_full_store_is_told_once_and_saving_goes_on_when_there_is_room() {
    let f = Fixture::new(LimitedSecrets::new(2));
    f.store("imperium.ratio.key.elsewhere", "k");
    f.state().session_keys("s1").unwrap();
    let journal = f.state().journal("s1");
    journal.append(&batch("root")).unwrap();
    let error = journal.set_head("root", &head(1)).unwrap_err();
    assert!(error.contains("credential store is full"), "{error}");
    journal.set_head("root", &head(2)).unwrap();
    assert!(!f.dir.path().join("ratio-heads.sealed").exists());

    let restarted = f.state().journal("s1");
    assert_eq!(restarted.head("root"), None);
    assert_eq!(restarted.batches("root"), Vec::new());
    restarted.set_head("root", &head(1)).unwrap();

    f.secrets
        .delete(&secret("imperium.ratio.key.elsewhere".into()).unwrap())
        .unwrap();
    restarted.set_head("root", &head(3)).unwrap();
    assert_eq!(f.state().journal("s1").head("root"), Some(head(3)));
    assert_eq!(f.state().journal("s1").batches("root").len(), 1);
}
