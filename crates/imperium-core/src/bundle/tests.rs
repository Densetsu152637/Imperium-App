//! Bundles of a session made on disk and loaded as an archived one, so each test plants a secret
//! exactly where it wants one. The rows named L1 to L12, L36 and L38 are the bundle's part of the
//! leak test matrix.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use imperium_config::{Config, Layer, MemorySecrets, Paths, SecretStore as _};
use imperium_protocol::methods::{
    RedactionReport, RedactionStrength, SessionBranchParams, SessionImportParams,
};
use serde_json::{Value, json};

use super::*;
use crate::export::redaction::switches;

const ID: &str = "s1";
/// A stored secret with no shape of its own: only knowing its value finds it.
const SECRET: &str = "zebra/quartz+7?mea\"dow";
/// A long string that only looks like a token.
const LIKELY: &str = "abcdefghijklmnopqrstuvwxyz0123456789";

fn github_token() -> String {
    ["ghp_", "abcdefghijklmnopqrstuvwxyz0123"].concat()
}

/// A daemon that knows [`SECRET`], with one archived session.
struct World {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
    state: Arc<DaemonState>,
}

/// What the session of a [`World`] holds.
struct Session {
    title: String,
    events: Vec<Value>,
    conversation: Value,
    turns: Vec<Value>,
    agent: Value,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            title: "Fix the parser".into(),
            events: vec![event(json!({"type": "turn_started", "text": "hello"}))],
            conversation: json!([{"role": "user", "content": "hello"}]),
            turns: vec![json!({"events": 1, "messages": 1})],
            agent: json!({"messages": []}),
        }
    }
}

fn event(event: Value) -> Value {
    json!({"agent_id": "root", "event": event})
}

fn tool_output(text: &str) -> Value {
    event(json!({"type": "tool_finished", "call_id": "c1", "ok": true, "output": text}))
}

fn attached(path: &Path, name: &str) -> Value {
    event(
        json!({"type": "turn_started", "text": "see this", "attachments": [{
            "id": "a1", "name": name, "kind": "file", "mime": "application/octet-stream", "size": 1,
            "path": path,
        }]}),
    )
}

impl World {
    fn new(session: Session) -> World {
        Self::with(|_| session)
    }

    /// `session` is given the session's project folder.
    fn with(session: impl FnOnce(&Path) -> Session) -> World {
        let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let session = session(project.path());
        let paths = Paths::under(home.path());
        let folder = paths.data_dir().join("sessions");
        std::fs::create_dir_all(folder.join(format!("{ID}.agents"))).unwrap();
        let lines = |items: &[Value]| {
            items
                .iter()
                .map(|item| format!("{item}\n"))
                .collect::<String>()
        };
        let meta = json!({"project_dir": project.path(), "archived": true,
                          "title": session.title, "model": "fake:m"});
        for (name, text) in [
            (format!("{ID}.jsonl"), lines(&session.events)),
            (format!("{ID}.meta.json"), meta.to_string()),
            (
                format!("{ID}.messages.json"),
                session.conversation.to_string(),
            ),
            (format!("{ID}.turns.jsonl"), lines(&session.turns)),
            (format!("{ID}.agents/t1.json"), session.agent.to_string()),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        let secrets = MemorySecrets::new();
        secrets
            .store(&"github.token".parse().unwrap(), SECRET)
            .unwrap();
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        let state = DaemonState::with_secrets(paths, settings, None, Arc::new(secrets));
        state.resume_sessions();
        let world = World {
            home,
            project,
            state,
        };
        assert_eq!(world.state.archived_sessions().len(), 1);
        world
    }

    fn exports(&self) -> std::path::PathBuf {
        self.state.data_dir().join("exports")
    }

    fn preview(&self, params: &SessionBundleParams) -> RedactionReport {
        let params = SessionBundleParams {
            dry_run: true,
            ..params.clone()
        };
        let previewed = self.state.bundle_session(&params).unwrap();
        assert!(previewed.file.is_none() && previewed.manifest.is_none());
        previewed.report
    }

    /// Previews and then makes the bundle.
    fn bundle(&self, params: &SessionBundleParams) -> Result<SessionBundleResult, BundleError> {
        self.preview(params);
        self.state.bundle_session(params)
    }

    /// No bundle, and nothing of one, is in the folder of bundles.
    fn assert_no_file(&self) {
        let left: Vec<_> = std::fs::read_dir(self.exports())
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name != "written.json")
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

fn params() -> SessionBundleParams {
    SessionBundleParams {
        session_id: ID.into(),
        ..SessionBundleParams::default()
    }
}

/// Every file of the bundle, by name, in its order.
fn unzip(made: &SessionBundleResult) -> Vec<(String, Vec<u8>)> {
    let path = &made.file.as_ref().unwrap().path;
    let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
    (0..archive.len())
        .map(|index| {
            let mut entry = archive.by_index(index).unwrap();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (entry.name().unwrap().into_owned(), bytes)
        })
        .collect()
}

/// `secret` as a tool may print it.
fn spellings(secret: &str) -> [String; 5] {
    let escaped = Value::String(secret.into()).to_string();
    [
        secret.into(),
        escaped[1..escaped.len() - 1].into(),
        imperium_cloud_client::oauth::percent_encode(secret),
        STANDARD.encode(secret),
        URL_SAFE_NO_PAD.encode(secret),
    ]
}

#[track_caller]
fn assert_absent(bytes: &[u8], secret: &str, what: &str) {
    for spelling in spellings(secret) {
        let found = bytes
            .windows(spelling.len())
            .any(|window| window == spelling.as_bytes());
        assert!(!found, "{what} holds {spelling}");
    }
}

/// Makes the bundle and checks that no spelling of `secret` is in the file, in any entry or name
/// of it, in its manifest or in the preview.
#[track_caller]
fn assert_replaced(world: &World, params: &SessionBundleParams, secret: &str) {
    let report = world.preview(params);
    assert!(!report.spans.is_empty(), "the preview shows the finding");
    assert_absent(&serde_json::to_vec(&report).unwrap(), secret, "the preview");
    let made = world.bundle(params).unwrap();
    assert_absent(&serde_json::to_vec(&made).unwrap(), secret, "the result");
    let file = std::fs::read(&made.file.as_ref().unwrap().path).unwrap();
    assert_absent(&file, secret, "the file");
    for (name, bytes) in unzip(&made) {
        assert_absent(name.as_bytes(), secret, "a name");
        assert_absent(&bytes, secret, &name);
    }
}

#[test]
fn the_archive_holds_the_listed_files_and_every_hash_matches() {
    let world = World::with(|project| {
        std::fs::write(project.join("notes.txt"), "read me").unwrap();
        Session {
            events: vec![attached(&project.join("notes.txt"), "notes.txt")],
            ..Session::default()
        }
    });
    let made = world.bundle(&params()).unwrap();
    let files = unzip(&made);
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "manifest.json",
            "journal.jsonl",
            "conversation.json",
            "turns.jsonl",
            "agents/t1.json",
            "artefacts/notes.txt",
        ]
    );
    let manifest: BundleManifest = serde_json::from_slice(&files[0].1).unwrap();
    assert_eq!(Some(&manifest), made.manifest.as_ref());
    assert_eq!(manifest.format, "1.0");
    assert_eq!(manifest.title, "Fix the parser");
    assert_eq!(manifest.models, ["fake:m"]);
    assert_eq!(manifest.files.len(), files.len() - 1);
    for (listed, (name, bytes)) in manifest.files.iter().zip(&files[1..]) {
        assert_eq!(&listed.name, name);
        assert_eq!(listed.size, bytes.len() as u64);
        assert_eq!(listed.sha256, sha256(bytes));
    }
    let file = made.file.unwrap();
    assert_eq!(file.name, "fix-the-parser.imperium-session");
    assert_eq!(file.sha256, sha256(&std::fs::read(&file.path).unwrap()));
    // The project folder is the user's own.
    let project = world.project.path().to_string_lossy().into_owned();
    assert_absent(&files[0].1, &project, "the manifest");
    assert_absent(&files[1].1, &project, "the journal");
}

#[test]
fn a_bundle_needs_a_preview_of_the_session_as_it_is_with_the_same_choices() {
    let world = World::new(Session::default());
    let refused = |params: &SessionBundleParams| {
        matches!(
            world.state.bundle_session(params),
            Err(BundleError::NotPreviewed)
        )
    };
    assert!(refused(&params()));
    world.preview(&params());
    let with_memory = SessionBundleParams {
        include_memory: true,
        ..params()
    };
    assert!(refused(&with_memory));
    let journal = world.state.data_dir().join(format!("sessions/{ID}.jsonl"));
    let mut more = File::options().append(true).open(journal).unwrap();
    writeln!(more, "{}", tool_output("later")).unwrap();
    drop(more);
    assert!(refused(&params()));
    world.assert_no_file();
    world.preview(&params());
    assert!(world.state.bundle_session(&params()).is_ok());
}

#[test]
fn l1_a_secret_in_a_tools_output_is_replaced() {
    let world = World::new(Session {
        events: vec![tool_output(&spellings(SECRET).join("\nthen "))],
        ..Session::default()
    });
    assert_replaced(&world, &params(), SECRET);
}

#[test]
fn l2_a_secret_in_a_user_message_is_replaced() {
    let world = World::new(Session {
        conversation: json!([{"role": "user", "content": format!("use {SECRET} now")}]),
        ..Session::default()
    });
    assert_replaced(&world, &params(), SECRET);
}

#[test]
fn l3_a_secret_in_the_turn_index_is_replaced() {
    let world = World::new(Session {
        turns: vec![json!({"events": 1, "messages": 1, "text": format!("use {SECRET}")})],
        ..Session::default()
    });
    assert_replaced(&world, &params(), SECRET);
}

#[test]
fn l4_a_secret_in_a_subagents_state_is_replaced() {
    let world = World::new(Session {
        agent: json!({"messages": [{"role": "tool", "content": format!("got {SECRET}")}]}),
        ..Session::default()
    });
    assert_replaced(&world, &params(), SECRET);
}

#[test]
fn l5_a_secret_in_the_title_is_replaced() {
    let token = github_token();
    let world = World::new(Session {
        title: format!("Rotate {token}"),
        ..Session::default()
    });
    assert_replaced(&world, &params(), &token);
}

#[test]
fn l6_a_secret_with_escapes_in_a_tool_calls_arguments_is_replaced() {
    let arguments = json!({"env": {"TOKEN": SECRET}}).to_string();
    let world = World::new(Session {
        events: vec![event(json!({"type": "tool_started", "call_id": "c1",
            "tool": "run_command", "summary": "run", "arguments": arguments}))],
        conversation: json!([{"role": "assistant", "content": "", "tool_calls": [
            {"id": "c1", "type": "function",
             "function": {"name": "run_command", "arguments": arguments}}]}]),
        ..Session::default()
    });
    assert_replaced(&world, &params(), SECRET);
}

#[test]
fn l7_a_secret_in_an_included_memory_is_replaced() {
    let block = format!("<relevant-memories>likes tea, uses {SECRET}</relevant-memories>\nhello");
    let world = World::new(Session {
        conversation: json!([{"role": "user", "content": block}]),
        ..Session::default()
    });
    let kept = SessionBundleParams {
        include_memory: true,
        ..params()
    };
    assert_replaced(&world, &kept, SECRET);
    let conversation = |params: &SessionBundleParams| {
        let files = unzip(&world.bundle(params).unwrap());
        let (_, bytes) = files.into_iter().nth(2).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    assert!(conversation(&kept).contains("likes tea"));
    assert!(!conversation(&params()).contains("likes tea"));
}

#[test]
fn l8_a_secret_in_a_text_artefact_is_replaced() {
    let world = World::with(|project| {
        std::fs::write(project.join("notes.txt"), format!("key: {SECRET}")).unwrap();
        Session {
            events: vec![event(json!({"type": "media_created", "path": "notes.txt",
                "kind": "image", "prompt": "a file"}))],
            ..Session::default()
        }
    });
    assert_replaced(&world, &params(), SECRET);
    let files = unzip(&world.bundle(&params()).unwrap());
    assert!(files.contains(&("artefacts/notes.txt".into(), b"key: [redacted]".to_vec())));
}

/// A session with one binary artefact, `photo.bin`, that holds `held`.
fn with_binary(held: &str) -> World {
    World::with(|project| {
        let bytes = [&b"\x89\0\x01"[..], held.as_bytes(), &b"\0"[..]].concat();
        std::fs::write(project.join("photo.bin"), bytes).unwrap();
        Session {
            events: vec![attached(&project.join("photo.bin"), "photo.bin")],
            ..Session::default()
        }
    })
}

fn choosing_it() -> SessionBundleParams {
    SessionBundleParams {
        include_binary: vec!["photo.bin".into()],
        ..params()
    }
}

#[test]
fn a_binary_artefact_is_absent_unless_it_is_chosen() {
    let world = with_binary("harmless");
    let has_it = |params: &SessionBundleParams| {
        unzip(&world.bundle(params).unwrap())
            .iter()
            .any(|(name, _)| name == "artefacts/photo.bin")
    };
    assert!(!has_it(&params()));
    assert!(has_it(&choosing_it()));
}

#[test]
fn l9_a_chosen_binary_artefact_with_a_secret_refuses_the_bundle() {
    let world = with_binary(SECRET);
    // Not chosen, it is no obstacle.
    assert!(world.bundle(&params()).is_ok());
    let world = with_binary(SECRET);
    let refused = world.bundle(&choosing_it()).unwrap_err();
    assert!(
        matches!(&refused, BundleError::BinarySecret(name) if name == "photo.bin"),
        "{refused}"
    );
    assert_absent(refused.to_string().as_bytes(), SECRET, "the refusal");
    world.assert_no_file();
}

/// A session whose binary artefact is `bytes` and has a token in its name, and the choice of it by
/// the name its preview shows instead.
fn with_renamed_binary(bytes: &[u8]) -> (World, SessionBundleParams) {
    let name = format!("{}.png", github_token());
    let world = World::with(|project| {
        std::fs::write(project.join(&name), bytes).unwrap();
        Session {
            events: vec![attached(&project.join(&name), &name)],
            ..Session::default()
        }
    });
    let report = world.preview(&params());
    let [listed] = report.artefacts.as_slice() else {
        panic!("one artefact is listed");
    };
    assert!(listed.binary && !listed.included, "{listed:?}");
    assert_ne!(listed.name, name);
    let choosing = SessionBundleParams {
        include_binary: vec![listed.name.clone()],
        ..params()
    };
    (world, choosing)
}

/// Binary content that goes on well after the part that tells it from text.
fn long_binary() -> Vec<u8> {
    (0..=u8::MAX)
        .cycle()
        .take(3 * redaction::LOOKED_AT)
        .collect()
}

#[test]
fn a_binary_artefact_chosen_by_the_name_shown_for_it_is_whole() {
    let bytes = long_binary();
    let (world, choosing) = with_renamed_binary(&bytes);
    let files = unzip(&world.bundle(&choosing).unwrap());
    let (_, shared) = files
        .iter()
        .find(|(name, _)| *name == format!("artefacts/{}", choosing.include_binary[0]))
        .expect("the artefact is in the bundle");
    assert!(
        *shared == bytes,
        "{} of {} bytes",
        shared.len(),
        bytes.len()
    );
}

#[test]
fn l9_a_secret_late_in_a_binary_artefact_chosen_by_the_name_shown_for_it_refuses_the_bundle() {
    let bytes = [&long_binary()[..], SECRET.as_bytes(), &b"\0"[..]].concat();
    let (world, choosing) = with_renamed_binary(&bytes);
    let refused = world.bundle(&choosing).unwrap_err();
    assert!(
        matches!(&refused, BundleError::BinarySecret(name) if *name == choosing.include_binary[0]),
        "{refused}"
    );
    world.assert_no_file();
}

#[test]
fn l10_an_artefact_whose_name_holds_a_secret_is_renamed() {
    let token = github_token();
    let world = World::with(|project| {
        std::fs::write(project.join("plain.txt"), "plain").unwrap();
        Session {
            events: vec![attached(
                &project.join("plain.txt"),
                &format!("{token}.txt"),
            )],
            ..Session::default()
        }
    });
    assert_replaced(&world, &params(), &token);
    let files = unzip(&world.bundle(&params()).unwrap());
    let last = files.last().map(|(name, _)| name.as_str());
    assert!(
        last.is_some_and(|name| name.starts_with("artefacts/artefact-0")),
        "{last:?}"
    );
}

/// The preview is checked for every row by [`assert_replaced`]; this is the context around the
/// finding, where the text would show.
#[test]
fn l11_the_preview_shows_the_text_around_a_secret_only() {
    let world = World::new(Session {
        events: vec![tool_output(&format!("before {SECRET} after"))],
        ..Session::default()
    });
    let report = world.preview(&params());
    assert!(
        report
            .spans
            .iter()
            .any(|span| span.before == "before " && span.after == " after"),
        "{report:?}"
    );
    assert_absent(&serde_json::to_vec(&report).unwrap(), SECRET, "the preview");
}

#[test]
fn l12_without_the_redaction_pass_the_final_scan_fails_and_leaves_no_file() {
    for secret in spellings(SECRET).into_iter().chain([github_token()]) {
        let world = World::new(Session {
            events: vec![tool_output(&format!("it is {secret} today"))],
            ..Session::default()
        });
        switches::PASS_OFF.set(true);
        let refused = world.bundle(&params());
        switches::PASS_OFF.set(false);
        let refused = refused.unwrap_err();
        assert!(
            matches!(&refused, BundleError::FinalScan(name) if name == "journal.jsonl"),
            "{secret}: {refused}"
        );
        assert_absent(refused.to_string().as_bytes(), SECRET, "the refusal");
        world.assert_no_file();
    }
}

#[test]
fn l38_without_the_byte_check_the_final_scan_refuses_a_binary_artefact() {
    let world = with_binary(SECRET);
    switches::BYTE_CHECK_OFF.set(true);
    let refused = world.bundle(&choosing_it());
    switches::BYTE_CHECK_OFF.set(false);
    let refused = refused.unwrap_err();
    assert!(
        matches!(&refused, BundleError::FinalScan(name) if name == "artefacts/photo.bin"),
        "{refused}"
    );
    world.assert_no_file();
}

/// Publishes `entries` the way a bundle is.
fn publish_entries(world: &World, entries: &[Entry]) -> Result<BundleFile, BundleError> {
    let options = RedactionOptions::default();
    let (_, scan) = redaction::redact(&world.state, ID, Vec::new(), &options, true).unwrap();
    publish(&world.state.exports(LIMITS), &scan, "made", entries)
}

#[test]
fn l36_an_entry_of_no_kind_or_an_unknown_one_fails_and_leaves_no_file() {
    let world = World::new(Session::default());
    for kind in [None, Some("other")] {
        let entries = [
            Entry::new(MANIFEST, TEXT, b"{}".to_vec()),
            Entry {
                name: "extra.dat".into(),
                kind,
                bytes: b"harmless".to_vec(),
                pack: None,
            },
        ];
        let refused = publish_entries(&world, &entries).unwrap_err();
        assert!(
            matches!(&refused, BundleError::UnknownKind(name) if name == "extra.dat"),
            "{refused}"
        );
        world.assert_no_file();
    }
}

#[test]
fn a_signature_is_64_bytes() {
    let world = World::new(Session::default());
    let signed = |length| {
        let entries = [Entry::new("manifest.sig", SIGNATURE, vec![1; length])];
        publish_entries(&world, &entries)
    };
    assert!(signed(63).is_err());
    assert!(signed(64).is_ok());
}

#[test]
fn a_certain_finding_cannot_be_kept_and_a_likely_one_can() {
    let world = World::new(Session {
        events: vec![tool_output(&format!("{LIKELY} and {SECRET}"))],
        conversation: json!([{"role": "tool", "content": format!("{LIKELY} and {SECRET}")}]),
        ..Session::default()
    });
    let report = world.preview(&params());
    let id = |strength: RedactionStrength| {
        let span = report.spans.iter().find(|span| span.strength == strength);
        span.expect("a finding of each strength").id.clone()
    };
    let keeping = |id: String| SessionBundleParams {
        keep: vec![id],
        ..params()
    };

    let certain = keeping(id(RedactionStrength::Certain));
    let refused = world.state.bundle_session(&certain).unwrap_err();
    assert!(
        matches!(
            refused,
            BundleError::Redaction(RedactionError::Certain(ref id)) if *id == certain.keep[0]
        ),
        "{refused}"
    );
    let unknown = world.state.bundle_session(&keeping("0123".into()));
    assert!(matches!(
        unknown,
        Err(BundleError::Redaction(RedactionError::NoFinding(_)))
    ));
    world.assert_no_file();

    // The plain bundle replaces it, and the one that keeps it leaves every occurrence.
    let holding_it = |params: &SessionBundleParams| {
        let files = unzip(&world.state.bundle_session(params).unwrap());
        let holding = files
            .iter()
            .filter(|(_, bytes)| String::from_utf8_lossy(bytes).contains(LIKELY))
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for (name, bytes) in &files {
            assert_absent(bytes, SECRET, name);
        }
        holding
    };
    assert!(holding_it(&params()).is_empty());
    assert_eq!(
        holding_it(&keeping(id(RedactionStrength::Heuristic))),
        ["journal.jsonl", "conversation.json"]
    );
}

#[test]
fn a_bundle_over_its_limits_is_refused_before_anything_is_written() {
    let world = World::new(Session::default());
    world.preview(&params());
    for limits in [
        Limits {
            bundle_bytes: 100,
            ..LIMITS
        },
        Limits {
            bundle_entries: 4,
            ..LIMITS
        },
    ] {
        let refused = bundle(&world.state, &params(), limits, true).unwrap_err();
        assert!(
            matches!(
                refused,
                BundleError::TooLarge(..) | BundleError::TooManyEntries(5, 4)
            ),
            "{refused}"
        );
        world.assert_no_file();
    }

    // An artefact alone can be over it.
    let world = World::with(|project| {
        std::fs::write(project.join("long.txt"), "long ".repeat(100)).unwrap();
        Session {
            events: vec![attached(&project.join("long.txt"), "long.txt")],
            ..Session::default()
        }
    });
    let limits = Limits {
        bundle_bytes: 499,
        ..LIMITS
    };
    let refused = bundle(&world.state, &params(), limits, true).unwrap_err();
    assert!(matches!(refused, BundleError::TooLarge(..)), "{refused}");
}

#[test]
fn a_full_folder_refuses_a_new_bundle_and_says_how_to_make_room() {
    let world = World::new(Session::default());
    let first = world.bundle(&params()).unwrap().file.unwrap();
    for limits in [
        Limits {
            folder_files: 1,
            ..LIMITS
        },
        Limits {
            folder_bytes: first.size + 1,
            ..LIMITS
        },
    ] {
        let refused = bundle(&world.state, &params(), limits, true).unwrap_err();
        assert!(
            matches!(refused, BundleError::FolderFull { .. }),
            "{refused}"
        );
        let refused = refused.to_string();
        assert!(refused.contains("session.bundle_remove"), "{refused}");
        assert!(refused.contains(&first.name), "{refused}");
        let bundles = std::fs::read_dir(world.exports()).unwrap().count();
        assert_eq!(bundles, 2, "the first bundle and the record");
    }
    world.state.remove_bundle(&first.name).unwrap();
    let limits = Limits {
        folder_files: 1,
        ..LIMITS
    };
    assert!(bundle(&world.state, &params(), limits, true).is_ok());
}

#[test]
fn a_bundle_is_gone_a_day_after_it_was_written() {
    let world = World::new(Session::default());
    let file = world.bundle(&params()).unwrap().file.unwrap();
    std::fs::write(world.exports().join("cut-short.partial"), "half").unwrap();
    let hours = |hours: u64| SystemTime::now() + Duration::from_secs(hours * 60 * 60);
    world.state.sweep_bundles(hours(23)).unwrap();
    assert!(Path::new(&file.path).exists());
    assert!(!world.exports().join("cut-short.partial").exists());
    world.state.sweep_bundles(hours(25)).unwrap();
    assert!(!Path::new(&file.path).exists());
    assert!(matches!(
        world.state.remove_bundle(&file.name),
        Err(BundleError::NoBundle)
    ));
}

fn read(world: &World, name: &str, offset: u64, len: u64) -> Result<Vec<u8>, BundleError> {
    let part = world.state.read_bundle(&SessionBundleReadParams {
        name: name.into(),
        offset,
        len,
    })?;
    Ok(STANDARD.decode(part.data).unwrap())
}

#[test]
fn a_bundle_read_in_parts_is_the_file() {
    let world = World::new(Session::default());
    let file = world.bundle(&params()).unwrap().file.unwrap();
    let mut whole = Vec::new();
    loop {
        let part = read(&world, &file.name, whole.len() as u64, 100).unwrap();
        if part.is_empty() {
            break;
        }
        whole.extend(part);
    }
    assert_eq!(whole, std::fs::read(&file.path).unwrap());
    assert_eq!(whole.len() as u64, file.size);
    for len in [0, BUNDLE_CHUNK_BYTES + 1] {
        assert!(matches!(
            read(&world, &file.name, 0, len),
            Err(BundleError::ChunkSize)
        ));
    }
    assert!(read(&world, &file.name, 0, BUNDLE_CHUNK_BYTES).is_ok());
    world.state.remove_bundle(&file.name).unwrap();
    assert!(matches!(
        read(&world, &file.name, 0, 1),
        Err(BundleError::NoBundle)
    ));
}

#[test]
fn only_a_bundle_the_daemon_wrote_can_be_read_or_removed() {
    let world = World::new(Session::default());
    let file = world.bundle(&params()).unwrap().file.unwrap();
    let foreign = world.exports().join("foreign.imperium-session");
    std::fs::write(&foreign, "mine").unwrap();
    let names = [
        "foreign.imperium-session".to_string(),
        "written.json".into(),
        String::new(),
        ".".into(),
        "..".into(),
        format!("../exports/{}", file.name),
        format!(r"..\exports\{}", file.name),
        format!("./{}", file.name),
        format!("C:{}", file.name),
        file.path.clone(),
    ];
    for name in &names {
        assert!(
            matches!(read(&world, name, 0, 10), Err(BundleError::NoBundle)),
            "{name}"
        );
        assert!(
            matches!(world.state.remove_bundle(name), Err(BundleError::NoBundle)),
            "{name}"
        );
    }
    // Not even when the record is made to name them.
    let record: Vec<Value> = names
        .iter()
        .filter(|name| *name != "foreign.imperium-session" && *name != "written.json")
        .map(|name| json!({"name": name, "size": 4, "sha256": ""}))
        .collect();
    std::fs::write(
        world.exports().join("written.json"),
        Value::Array(record).to_string(),
    )
    .unwrap();
    for name in &names {
        assert!(read(&world, name, 0, 10).is_err(), "{name}");
    }
    assert!(foreign.exists() && Path::new(&file.path).exists());
}

/// A file is read from the session's own folders only, whatever its journal names now.
#[test]
fn a_file_outside_the_sessions_folders_is_left_out() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("private.txt"), "not yours").unwrap();
    let world = World::with(|project| {
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), project.join("link")).unwrap();
        Session {
            events: vec![
                attached(&outside.path().join("private.txt"), "private.txt"),
                attached(&project.join("link").join("private.txt"), "linked.txt"),
                event(json!({"type": "media_created", "path": "../private.txt",
                    "kind": "image", "prompt": "a file"})),
            ],
            ..Session::default()
        }
    });
    let made = world.bundle(&params()).unwrap();
    assert!(
        made.report
            .artefacts
            .iter()
            .all(|artefact| !artefact.included),
        "{:?}",
        made.report.artefacts
    );
    assert_eq!(made.report.artefacts.len(), 3);
    for (name, bytes) in unzip(&made) {
        assert_absent(&bytes, "not yours", &name);
    }
}

#[test]
fn artefacts_with_one_name_or_an_unsafe_one_get_their_own() {
    let world = World::with(|project| {
        let names = ["a.txt", "b.txt", "c.txt", "d.txt"];
        for name in names {
            std::fs::write(project.join(name), name).unwrap();
        }
        let shown = ["Notes.txt", "notes.txt", "nul.txt", "../up.txt"];
        Session {
            events: names
                .iter()
                .zip(shown)
                .map(|(name, shown)| attached(&project.join(name), shown))
                .collect(),
            ..Session::default()
        }
    });
    let files = unzip(&world.bundle(&params()).unwrap());
    let artefacts: Vec<&str> = files
        .iter()
        .filter_map(|(name, _)| name.strip_prefix("artefacts/"))
        .collect();
    assert_eq!(
        artefacts,
        [
            "Notes.txt",
            "artefact-1.txt",
            "artefact-2.txt",
            "artefact-3.txt"
        ]
    );
}

#[test]
fn an_entry_that_shrinks_too_much_is_stored_as_it_is() {
    let world = World::new(Session {
        events: vec![tool_output(&"far ".repeat(100_000))],
        ..Session::default()
    });
    let made = world.bundle(&params()).unwrap();
    let path = made.file.unwrap().path;
    let mut archive = ZipArchive::new(File::open(path).unwrap()).unwrap();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).unwrap();
        assert!(entry.size() <= entry.compressed_size() * LIMITS.ratio);
    }
}

/// The names of the user's own short secrets are for the user, not for whoever gets the bundle.
#[test]
fn the_manifest_does_not_name_the_users_secrets() {
    let world = World::new(Session::default());
    let secrets = world.state.secrets();
    secrets
        .store(&"huggingface".parse().unwrap(), "short")
        .unwrap();
    let made = world.bundle(&params()).unwrap();
    assert_eq!(made.report.too_short, ["huggingface"]);
    let manifest = made.manifest.unwrap();
    assert!(manifest.redaction.too_short.is_empty());
    assert!(world.home.path().exists());
}

/// The bundle of a world's session, and the parameters that import it.
fn made_bundle(world: &World) -> (SessionBundleResult, SessionImportParams) {
    let made = world.bundle(&params()).unwrap();
    let import = SessionImportParams {
        path: made.file.as_ref().unwrap().path.clone(),
        searchable: false,
    };
    (made, import)
}

#[tokio::test]
async fn search_includes_an_import_only_with_its_own_opt_in() {
    for searchable in [false, true] {
        let world = World::new(Session::default());
        let (_, mut import) = made_bundle(&world);
        import.searchable = searchable;
        let id = world.state.import_session(&import).unwrap().session_id;
        let result = world
            .state
            .search_sessions(imperium_protocol::methods::SessionSearchParams {
                query: "hello".into(),
                archived: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(result.hits.iter().any(|hit| hit.session_id == ID));
        assert_eq!(
            result.hits.iter().any(|hit| hit.session_id == id),
            searchable
        );
    }
}

#[test]
fn an_import_keeps_the_bundles_events_under_a_new_id_and_stays_read_only() {
    let world = World::new(Session {
        events: vec![
            event(json!({"type": "turn_started", "text": "hello"})),
            event(json!({"type": "permission_requested", "request_id": 1,
                         "tool": "shell", "summary": "run it"})),
        ],
        ..Session::default()
    });
    let (made, import) = made_bundle(&world);
    let source =
        std::fs::read(world.state.data_dir().join(format!("sessions/{ID}.jsonl"))).unwrap();
    let id = world.state.import_session(&import).unwrap().session_id;
    assert_ne!(id, ID);
    assert_eq!(world.state.import_session(&import).unwrap().session_id, id);
    assert_eq!(world.state.archived_sessions().len(), 2);
    assert_eq!(
        std::fs::read(world.state.data_dir().join(format!("sessions/{ID}.jsonl"))).unwrap(),
        source
    );
    let journal =
        std::fs::read(world.state.data_dir().join(format!("sessions/{id}.jsonl"))).unwrap();
    let files = unzip(&made);
    assert_eq!(
        journal,
        files
            .iter()
            .find(|(name, _)| name == "journal.jsonl")
            .unwrap()
            .1
    );

    // The record is made up here, and holds after a restart.
    let paths = Paths::under(world.home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let restarted =
        DaemonState::with_secrets(paths, settings, None, Arc::new(MemorySecrets::new()));
    restarted.resume_sessions();
    for state in [&world.state, &restarted] {
        let listed = state
            .archived_sessions()
            .into_iter()
            .find(|summary| summary.session_id == id)
            .unwrap();
        assert!(
            listed
                .imported_from
                .is_some_and(|from| from.source_id == ID)
        );
        assert!(listed.project_dir.is_empty() && listed.environment_id.is_none());
        assert!(listed.permission_mode.is_none() && listed.harness.is_none());
        // Nothing runs, so there is nothing to send to, answer, rewind, move or merge.
        assert!(state.session(&id).is_none());
        assert!(state.unarchive(&id).is_err());
        let branch = state.branch(&SessionBranchParams {
            session_id: id.clone(),
            at: None,
            title: None,
            worktree: false,
            environment_id: None,
        });
        assert!(branch.is_err_and(|why| why.contains("imported")));
    }
}

#[test]
fn a_refused_import_leaves_no_session() {
    let world = World::new(Session::default());
    let path = world.home.path().join("bad.imperium-session");
    std::fs::write(&path, import::tests::bundle("1.0", &[("CON.txt", b"x")])).unwrap();
    let count = || {
        std::fs::read_dir(world.state.data_dir().join("sessions"))
            .unwrap()
            .count()
    };
    let before = count();
    let refused = world.state.import_session(&SessionImportParams {
        path: path.to_string_lossy().into_owned(),
        searchable: false,
    });
    assert!(refused.is_err());
    assert_eq!(count(), before);
}

/// A repository in the session's project folder with one commit, and checkpoint records.
struct Repo<'a>(&'a World);

impl<'a> Repo<'a> {
    fn new(world: &'a World, committed: &[(&str, &[u8])]) -> Self {
        let repo = Repo(world);
        repo.git(&["init", "--quiet"]);
        repo.write(committed);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "--quiet", "--allow-empty", "-m", "start"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        let dir = self.0.project.path();
        let mut git = crate::safe_git::command(dir);
        git.args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args);
        crate::safe_git::text(&crate::safe_git::run(&mut git).unwrap())
    }

    fn write(&self, files: &[(&str, &[u8])]) {
        for (name, bytes) in files {
            std::fs::write(self.0.project.path().join(name), bytes).unwrap();
        }
    }

    /// Records checkpoint `number` with `files` added over HEAD.
    fn checkpoint(&self, number: u32, files: &[(&str, &[u8])]) -> String {
        self.write(files);
        self.git(&["add", "-A"]);
        let tree = self.git(&["write-tree"]);
        let commit = self.git(&["commit-tree", &tree, "-p", "HEAD", "-m", "checkpoint"]);
        self.git(&["reset", "--quiet", "--hard", "HEAD"]);
        let reference = format!("refs/imperium/checkpoints/{ID}/{number}");
        self.git(&["update-ref", &reference, &commit]);
        let records = crate::checkpoints::records_dir(self.0.state.data_dir(), ID);
        std::fs::create_dir_all(&records).unwrap();
        let root = self.0.project.path().to_string_lossy().into_owned();
        let record = json!({
            "number": number, "at_unix_ms": 1, "kind": "turn", "prompt": "",
            "repos": [{"root": root, "commit": commit, "reference": reference}],
        });
        std::fs::write(records.join(format!("{number}.json")), record.to_string()).unwrap();
        commit
    }
}

fn with_checkpoints(accepted: &[u32]) -> SessionBundleParams {
    SessionBundleParams {
        include_checkpoints: true,
        checkpoints: accepted.to_vec(),
        ..params()
    }
}

fn signed() -> SessionBundleParams {
    SessionBundleParams {
        sign: true,
        ..params()
    }
}

fn entry_named(made: &SessionBundleResult, name: &str) -> Option<Vec<u8>> {
    unzip(made)
        .into_iter()
        .find(|(known, _)| known == name)
        .map(|(_, bytes)| bytes)
}

fn reason_of(report: &RedactionReport, name: &str) -> String {
    report
        .artefacts
        .iter()
        .find(|line| line.name == name)
        .and_then(|line| line.reason.clone())
        .unwrap_or_default()
}

#[test]
fn l13_l14_l17_a_checkpoint_with_a_secret_is_left_out_and_the_file_named() {
    let world = World::new(Session::default());
    let repo = Repo::new(&world, &[("kept.txt", b"kept")]);
    let token = github_token();
    repo.checkpoint(1, &[(".env", format!("KEY={SECRET}").as_bytes())]);
    repo.checkpoint(2, &[("kept.txt", token.as_bytes())]);
    repo.checkpoint(3, &[(token.as_str(), b"x")]);
    let params = with_checkpoints(&[]);
    let report = world.preview(&params);
    assert!(reason_of(&report, "checkpoints/1-0").starts_with(".env: "));
    assert!(reason_of(&report, "checkpoints/2-0").starts_with("kept.txt: "));
    assert!(reason_of(&report, "checkpoints/3-0").contains("file's name"));
    assert!(reason_of(&report, "checkpoints").contains("every checkpoint was left out"));
    let made = world.state.bundle_session(&params).unwrap();
    assert!(entry_named(&made, "checkpoints.pack").is_none());
    let listing = entry_named(&made, "checkpoints.json").unwrap();
    assert_absent(&listing, SECRET, "the listing");
    assert_absent(&listing, &token, "the listing");
}

#[test]
fn l15_the_pack_holds_only_what_the_checkpoints_add() {
    let world = World::new(Session::default());
    let token = github_token();
    let repo = Repo::new(&world, &[("old.txt", token.as_bytes())]);
    repo.git(&["rm", "--quiet", "old.txt"]);
    repo.git(&["commit", "--quiet", "-m", "removed"]);
    let commit = repo.checkpoint(1, &[("new.txt", b"new")]);
    let made = world.bundle(&with_checkpoints(&[])).unwrap();
    let out = tempfile::tempdir().unwrap();
    let pack = out.path().join("checkpoints.pack");
    std::fs::write(&pack, entry_named(&made, "checkpoints.pack").unwrap()).unwrap();
    let header = crate::pack_scan::header(&pack).unwrap();
    assert_eq!(header.prerequisites, [repo.git(&["rev-parse", "HEAD"])]);
    assert_eq!(header.heads[0].0, commit);
    let listed = repo.git(&["rev-list", "--objects", &commit, "^HEAD"]);
    // The commit, its tree and the new file: nothing of the history before.
    assert_eq!(listed.lines().count(), 3, "{listed}");
}

#[test]
fn l16_a_binary_file_needs_the_opt_in_and_a_known_value_still_leaves_it_out() {
    let world = World::new(Session::default());
    let repo = Repo::new(&world, &[]);
    repo.checkpoint(1, &[("plain.bin", b"\0\x01")]);
    repo.checkpoint(2, &[("held.bin", format!("\0{SECRET}").as_bytes())]);
    let report = world.preview(&with_checkpoints(&[]));
    assert!(reason_of(&report, "checkpoints/1-0").contains("binary"));
    let report = world.preview(&with_checkpoints(&[1, 2]));
    let lines: Vec<&str> = report.artefacts.iter().map(|a| a.name.as_str()).collect();
    assert!(lines.contains(&"checkpoints/1-0/plain.bin"), "{lines:?}");
    assert!(reason_of(&report, "checkpoints/2-0").contains("secret"));
}

#[test]
fn a_changed_selection_or_a_new_checkpoint_needs_a_new_preview() {
    let world = World::new(Session::default());
    let repo = Repo::new(&world, &[]);
    assert!(reason_of(&world.preview(&with_checkpoints(&[])), "checkpoints").contains("no check"));
    repo.checkpoint(1, &[("a.txt", b"a")]);
    let refused = |params: &SessionBundleParams| {
        matches!(
            world.state.bundle_session(params),
            Err(BundleError::NotPreviewed)
        )
    };
    assert!(refused(&with_checkpoints(&[])));
    world.preview(&with_checkpoints(&[]));
    assert!(refused(&with_checkpoints(&[1])));
    repo.checkpoint(2, &[("b.txt", b"b")]);
    assert!(refused(&with_checkpoints(&[])));
}

#[test]
fn l37_the_final_scan_reads_the_pack_itself() {
    let world = World::new(Session::default());
    let repo = Repo::new(&world, &[]);
    repo.checkpoint(1, &[(".env", SECRET.as_bytes())]);
    // The look before packing is skipped: the pack is made straight from the ref.
    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("checkpoints.pack");
    let reference = format!("refs/imperium/checkpoints/{ID}/1");
    repo.git(&[
        "bundle",
        "create",
        path.to_str().unwrap(),
        &reference,
        "^HEAD",
    ]);
    let entries = [Entry::pack(pack::PackFile {
        name: "checkpoints.pack".into(),
        size: std::fs::metadata(&path).unwrap().len(),
        sha256: String::new(),
        path,
        source: world.project.path().to_path_buf(),
    })];
    let refused = publish_entries(&world, &entries).unwrap_err();
    assert!(matches!(refused, BundleError::FinalScan(_)), "{refused}");
    world.assert_no_file();
}

/// A bundle written from `entries` as they are, at a path of the world's.
fn rewritten(world: &World, name: &str, entries: &[(String, Vec<u8>)]) -> std::path::PathBuf {
    let path = world.home.path().join(name);
    std::fs::write(&path, b"").unwrap();
    let entries: Vec<Entry> = entries
        .iter()
        .map(|(name, bytes)| Entry::new(name.clone(), TEXT, bytes.clone()))
        .collect();
    write_zip(&path, &entries, &BTreeSet::new()).unwrap();
    path
}

#[test]
fn a_signed_bundle_verifies_and_the_import_names_its_signer() {
    let world = World::new(Session::default());
    let made = world.bundle(&signed()).unwrap();
    let manifest = made.manifest.clone().unwrap();
    assert_eq!(manifest.format, "1.1");
    let signer = manifest.signer.unwrap();
    let fingerprint = crate::signing::fingerprint(&signer).unwrap();

    let entries = unzip(&made);
    assert_eq!(entries[1].0, "manifest.sig");
    assert_eq!(entries[1].1.len(), 64);
    let path = rewritten(&world, "good.imperium-session", &entries);
    let imported = world
        .state
        .import_session(&SessionImportParams {
            path: path.to_string_lossy().into_owned(),
            searchable: false,
        })
        .unwrap();
    let notice = imported.notice.unwrap();
    assert!(notice.contains(crate::signing::WARNING), "{notice}");
    assert!(notice.contains(&fingerprint), "{notice}");
    let listed = world
        .state
        .archived_sessions()
        .into_iter()
        .find(|summary| summary.session_id == imported.session_id)
        .unwrap();
    assert_eq!(listed.imported_from.unwrap().signer, Some(signer.clone()));

    // A pinned name is shown for its own key only.
    let pin = |fingerprint: &str, name: &str| {
        world
            .state
            .pin_signer(&imperium_protocol::methods::SigningPinEntry {
                fingerprint: fingerprint.into(),
                name: name.into(),
            })
    };
    pin(&fingerprint, "Ada").unwrap();
    assert!(crate::signing::signed_notice(&world.state, &signer).contains("Ada"));
    let other = "11".repeat(32);
    let notice = crate::signing::signed_notice(&world.state, &other);
    assert!(!notice.contains("Ada"), "{notice}");
    assert!(notice.contains(&crate::signing::fingerprint(&other).unwrap()));
    pin(&fingerprint, "").unwrap();
    assert!(world.state.signing_pins().unwrap().is_empty());
    assert!(pin("not a fingerprint", "Eve").is_err());
}

#[test]
fn a_changed_or_stripped_signed_bundle_fails_import() {
    let world = World::new(Session::default());
    let entries = unzip(&world.bundle(&signed()).unwrap());
    let refused = |name: &str, entries: &[(String, Vec<u8>)]| {
        import::read(&rewritten(&world, name, entries))
            .err()
            .unwrap_or_else(|| panic!("{name} imported"))
    };

    let mut changed = entries.clone();
    changed
        .iter_mut()
        .find(|(name, _)| name == "conversation.json")
        .unwrap()
        .1 = b"[]".to_vec();
    refused("file", &changed);
    let mut changed = entries.clone();
    changed[0].1.push(b' ');
    assert!(refused("manifest", &changed).contains("signature"));
    let mut added = entries.clone();
    added.push(("artefacts/extra.txt".into(), b"extra".to_vec()));
    assert!(refused("added", &added).contains("not in its manifest"));
    let mut unsigned = entries.clone();
    unsigned.remove(1);
    assert!(refused("no-signature", &unsigned).contains("no manifest.sig"));
    let mut nameless = entries.clone();
    let mut manifest: Value = serde_json::from_slice(&nameless[0].1).unwrap();
    manifest.as_object_mut().unwrap().remove("signer");
    nameless[0].1 = manifest.to_string().into_bytes();
    assert!(refused("no-signer", &nameless).contains("names no signer"));
}

#[test]
fn the_signing_key_in_a_session_is_replaced() {
    let seed = STANDARD.encode([9u8; 32]);
    let hex = "09".repeat(32);
    let world = World::new(Session {
        events: vec![tool_output(&format!("key {seed} or {hex}"))],
        ..Session::default()
    });
    world
        .state
        .secrets()
        .store(
            &imperium_config::SecretName::internal("imperium.signing"),
            &seed,
        )
        .unwrap();
    for (name, bytes) in unzip(&world.bundle(&signed()).unwrap()) {
        assert_absent(&bytes, &seed, &name);
        assert_absent(&bytes, &hex, &name);
    }
}

#[test]
fn signing_on_a_read_only_store_writes_nothing() {
    let world = World::new(Session::default());
    let paths = Paths::under(world.home.path());
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let secrets = tempfile::tempdir().unwrap();
    let state = DaemonState::with_secrets(
        paths,
        settings,
        None,
        Arc::new(imperium_config::DirectorySecrets::new(secrets.path())),
    );
    state.resume_sessions();
    state
        .bundle_session(&SessionBundleParams {
            dry_run: true,
            ..signed()
        })
        .unwrap();
    let refused = state.bundle_session(&signed());
    assert!(
        matches!(
            refused,
            Err(BundleError::Signing(crate::signing::SigningError::ReadOnly))
        ),
        "{refused:?}"
    );
    world.assert_no_file();
    assert_eq!(std::fs::read_dir(secrets.path()).unwrap().count(), 0);
}

/// The journal holds a digest for a labelled reply; the conversation and agent files hold its text.
#[test]
fn a_labelled_conversation_is_left_out_of_the_bundle() {
    let world = World::new(Session {
        events: vec![event(json!({"type": "conversation_labelled",
                                  "conversation": 0, "message": 1, "labels": 1}))],
        conversation: json!([{"role": "assistant", "content": "the private phrase"}]),
        agent: json!({"messages": [{"role": "assistant", "content": "the private phrase"}]}),
        ..Session::default()
    });
    let made = world.bundle(&params()).unwrap();
    for (name, bytes) in unzip(&made) {
        assert_absent(&bytes, "the private phrase", &name);
    }
    assert!(
        made.report
            .artefacts
            .iter()
            .any(|artefact| artefact.name == "conversation.json" && !artefact.included)
    );
}
