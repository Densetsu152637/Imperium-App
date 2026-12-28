use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_cloud_client::oauth::percent_encode;
use imperium_config::{Config, Layer, MemorySecrets, Paths, SecretStore};
use serde_json::json;

use super::known::FIXED_NAMES;
use super::*;
use imperium_config::CLOUD_KEY_SECRET;

/// What the passes of these tests look for: a folder and names that are nobody's, and `secret`
/// stored under `github.token`.
struct World {
    known: Known,
    places: Places,
}

const SECRET: &str = "zebra/quartz+7?meadow";

fn home() -> &'static str {
    if cfg!(windows) {
        r"C:\Users\quillon"
    } else {
        "/home/quillon"
    }
}

fn state(home: &Path) -> Arc<DaemonState> {
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let secrets = MemorySecrets::new();
    secrets
        .store(&"github.token".parse().unwrap(), SECRET)
        .unwrap();
    // A sign-in of a server no configuration names any more.
    let access = "mcp.gone_by.oauth.access".parse().unwrap();
    secrets.store(&access, "heronmarshlagoon").unwrap();
    let refresh = "mcp.gone_by.oauth.refresh".parse().unwrap();
    secrets.store(&refresh, "otter den=river!").unwrap();
    DaemonState::with_secrets(Paths::under(home), settings, None, Arc::new(secrets))
}

impl World {
    fn new() -> World {
        let home_dir = tempfile::tempdir().unwrap();
        let state = state(home_dir.path());
        let mut places = Places::default();
        places.add_folder(home(), "~", "the home folder");
        places.add_user("Quillon");
        places.add_computer("BASALT-9");
        let used = mentioned_servers(&[event(SessionEvent::ToolStarted {
            call_id: "c1".into(),
            tool: "mcp__gone_by__look__up".into(),
            summary: String::new(),
            arguments: None,
            parent_call_id: None,
        })]);
        World {
            known: Known::collect(&state, "s1", &used).unwrap(),
            places,
        }
    }

    fn pass(&self) -> Pass<'_> {
        let finder = Finder {
            known: &self.known,
            places: &self.places,
            keep_personal: false,
            keep_memories: false,
        };
        Pass::new(finder, true, Revision([7; 32]), &[])
    }

    /// `text` redacted, and the classes found in it.
    fn redact(&self, text: &str) -> (String, Vec<RedactionClass>) {
        let mut pass = self.pass();
        let mut text = text.to_string();
        pass.string("here", &mut text, Field::Text);
        let classes = pass.counts.keys().map(|(class, _)| *class).collect();
        (text, classes)
    }

    /// Checks that each text becomes what is beside it, by hits of `class` alone.
    fn check(&self, class: RedactionClass, cases: &[(&str, &str)]) {
        for (text, expected) in cases {
            let (redacted, classes) = self.redact(text);
            assert_eq!(redacted, *expected, "{text}");
            let expected = if text == expected {
                vec![]
            } else {
                vec![class]
            };
            assert_eq!(classes, expected, "{text}");
        }
    }
}

fn event(event: SessionEvent) -> AgentEvent {
    AgentEvent {
        agent_id: "root".into(),
        event,
    }
}

fn delta(text: &str) -> AgentEvent {
    event(SessionEvent::TextDelta { text: text.into() })
}

fn token() -> String {
    // Built from parts so secret scanners do not flag the test file.
    ["ghp_", "abcdefghijklmnopqrstuvwxyz0123"].concat()
}

#[test]
fn secrets_are_redacted_known_or_only_shaped_like_one() {
    let world = World::new();
    let commit = "9fceb02d0ae598e95dc970b74767f19372d61af8";
    let hash = format!("{commit}{}", &commit[..24]);
    world.check(
        RedactionClass::Secret,
        &[
            (format!("it is {SECRET}.").as_str(), "it is [redacted]."),
            (
                format!("export T={}", token()).as_str(),
                "export T=[redacted]",
            ),
            ("abcdefghijklmnopqrstuvwxyz0123456789", "[redacted]"),
            // A server the configuration no longer names, but the session's tools did.
            ("heronmarshlagoon", "[redacted]"),
            (
                format!("commit {commit} of {hash}").as_str(),
                format!("commit {commit} of {hash}").as_str(),
            ),
        ],
    );
}

/// Encoders leave different characters as they are, and an address may be inside another one.
#[test]
fn a_known_value_is_found_however_it_is_url_encoded() {
    use base64::Engine as _;
    let address = "https://x.example/zebra/quartz%2B7%3Fmeadow";
    let encoded = base64::engine::general_purpose::STANDARD.encode(address);
    World::new().check(
        RedactionClass::Secret,
        &[
            // Python's `quote`, JavaScript's `encodeURI`, and every character escaped.
            ("x=zebra/quartz%2B7%3Fmeadow&y=1", "x=[redacted]&y=1"),
            ("zebra/quartz+7%3Fmeadow, then", "[redacted], then"),
            ("%7a%65bra%2fquartz%2b7%3fmeadow", "[redacted]"),
            ("to=zebra%252Fquartz%252B7%253Fmeadow", "to=[redacted]"),
            // A form's spaces, with and without another escape.
            ("q=otter+den%3Driver!&r=1", "q=[redacted]&r=1"),
            ("q=otter+den=river!", "q=[redacted]"),
            (
                "caf%C3%A9 %zz %FF zebra%2Fquartz%2B7%3Fmeadow.",
                "caf%C3%A9 %zz %FF [redacted].",
            ),
            (encoded.as_str(), "[redacted]"),
            ("100%25 sure, 1+1%3D2", "100%25 sure, 1+1%3D2"),
        ],
    );
}

#[test]
fn credentials_sent_to_a_server_are_redacted() {
    World::new().check(
        RedactionClass::Remote,
        &[
            (
                "https://me:hunter2@git.example/r?page=2",
                "https://[redacted]@git.example/r?page=2",
            ),
            (
                "see https://x.example/a?page=2&access_token=abc#sig=def now",
                "see https://x.example/a?page=2&access_token=[redacted]#sig=[redacted] now",
            ),
            (
                "curl -H 'Authorization: Basic bWU6aHVudGVyMg==' https://x.example",
                "curl -H 'Authorization: Basic [redacted]' https://x.example",
            ),
            (
                r#"{"headers":{"Authorization":"Bearer abc"}}"#,
                r#"{"headers":{"Authorization":"[redacted]"}}"#,
            ),
            // How a repository is reached, and a sentence.
            ("ssh://git@git.example/r", "ssh://git@git.example/r"),
            (
                "Authorization: ask the owner",
                "Authorization: ask the owner",
            ),
        ],
    );
}

#[test]
fn this_computers_folders_are_redacted_however_they_are_spelled() {
    let world = World::new();
    let separator = std::path::MAIN_SEPARATOR;
    let file = format!("{}{separator}notes.txt", home());
    world.check(
        RedactionClass::Path,
        &[
            (
                format!("open {file}").as_str(),
                format!("open ~{separator}notes.txt").as_str(),
            ),
            // Inside a tool call's arguments, where a separator is escaped.
            (
                json!({ "path": file }).to_string().as_str(),
                json!({"path": format!("~{separator}notes.txt")})
                    .to_string()
                    .as_str(),
            ),
            (
                format!("{}x", home()).as_str(),
                format!("{}x", home()).as_str(),
            ),
            (
                format!("dir={}%2Fnotes", percent_encode(home())).as_str(),
                "dir=~%2Fnotes",
            ),
        ],
    );
    if cfg!(windows) {
        world.check(
            RedactionClass::Path,
            &[
                ("cd /c/Users/quillon/src", "cd ~/src"),
                ("cd /mnt/c/users/quillon", "cd ~"),
                ("file:///C:/Users/quillon/a", "file:///~/a"),
            ],
        );
    }
}

#[test]
fn personal_names_are_redacted_unless_kept() {
    let world = World::new();
    let text = "Quillon on basalt-9 (quillon.h@post.example), git@git.example, quillons";
    world.check(
        RedactionClass::Personal,
        &[(
            text,
            "[user] on [computer] ([email]), git@git.example, quillons",
        )],
    );
    let mut pass = world.pass();
    pass.finder.keep_personal = true;
    let mut kept = text.to_string();
    pass.text("here", &mut kept, Field::Text);
    assert_eq!(kept, text);
}

#[test]
fn memory_blocks_are_left_out_unless_kept() {
    let world = World::new();
    let text = "<relevant-memories>\nlikes tea\n</relevant-memories>\n\nhello";
    world.check(
        RedactionClass::Memory,
        &[
            (text, "[memories left out]\n\nhello"),
            ("a <relevant-memories>cut", "a [memories left out]"),
        ],
    );
    let mut pass = world.pass();
    pass.finder.keep_memories = true;
    let mut kept = text.to_string();
    pass.text("here", &mut kept, Field::Text);
    assert_eq!(kept, text);
}

/// A stored secret inside text that only looks like one is still certain, so no preview may offer
/// to keep it.
#[test]
fn a_known_value_inside_a_likely_one_is_certain() {
    let world = World::new();
    let mut pass = world.pass();
    let mut text = "abcdefgh12345678heronmarshlagoon99".to_string();
    pass.text("here", &mut text, Field::Text);
    assert_eq!(text, MASK);
    let certain = (RedactionClass::Secret, RedactionStrength::Certain);
    assert_eq!(pass.counts, BTreeMap::from([(certain, 1)]));
}

#[test]
fn a_secret_streamed_in_pieces_is_found_and_every_event_stays() {
    let world = World::new();
    let (head, tail) = SECRET.split_at(9);
    let events = vec![
        delta("the key is "),
        delta(head),
        // Another agent's reply between the pieces does not hide them.
        AgentEvent {
            agent_id: "t1".into(),
            event: SessionEvent::TextDelta { text: "hm".into() },
        },
        delta(tail),
        delta(", keep it"),
        event(SessionEvent::ToolFinished {
            call_id: "toolu_0123456789abcdefghijklmnopqrstuv".into(),
            ok: true,
            output: json!({ "line": format!("a\"{SECRET}\"") }).to_string(),
            tool: Some("mcp__gone_by__a_tool_with_a_long_name_2".into()),
            duration_ms: Some(1),
        }),
    ];
    let mut pass = world.pass();
    let redacted = pass.events(events).unwrap();
    assert_eq!(
        redacted[..5],
        [
            delta("the key is "),
            delta(MASK),
            AgentEvent {
                agent_id: "t1".into(),
                event: SessionEvent::TextDelta { text: "hm".into() },
            },
            delta(""),
            delta(", keep it"),
        ]
    );
    // An id and a tool's name are long and mixed, as a token is, and are left alone.
    assert_eq!(
        redacted[5..],
        [event(SessionEvent::ToolFinished {
            call_id: "toolu_0123456789abcdefghijklmnopqrstuv".into(),
            ok: true,
            output: json!({ "line": "a\"[redacted]\"" }).to_string(),
            tool: Some("mcp__gone_by__a_tool_with_a_long_name_2".into()),
            duration_ms: Some(1),
        })]
    );
    assert_eq!(pass.spans[0].place, "event 0");
}

#[test]
fn messages_keep_their_number_and_their_tool_calls() {
    let world = World::new();
    let mut messages = json!([
        {"role": "user", "content": format!("use {SECRET}")},
        {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function",
            "function": {"name": "run", "arguments": format!("{{\"token\":\"{SECRET}\"}}")}}]},
        {"role": "tool", "tool_call_id": "c1", "content": "done"},
    ]);
    world.pass().value("messages", &mut messages, Shape::Record);
    assert_eq!(
        messages,
        json!([
            {"role": "user", "content": "use [redacted]"},
            {"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "run", "arguments": "{\"token\":\"[redacted]\"}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "done"},
        ])
    );
}

#[test]
fn a_report_shows_the_text_around_a_secret_and_never_the_secret() {
    let world = World::new();
    let mut pass = world.pass();
    let long = "far ".repeat(30);
    let mut text = format!("{long}before {SECRET} between {} after", token());
    pass.text("here", &mut text, Field::Text);
    assert_eq!(pass.spans.len(), 2);
    assert!(pass.spans[0].before.ends_with("far before "));
    assert_eq!(pass.spans[0].before.chars().count(), 40);
    assert_eq!(pass.spans[0].after, " between [redacted] after");
    assert_eq!(pass.spans[1].what, "a GitHub token");
    let shown = serde_json::to_string(&pass.spans).unwrap();
    assert!(!shown.contains(SECRET) && !shown.contains(&token()));
    assert!(imperium_api::secrets::find(&shown).is_empty(), "{shown}");
}

#[test]
fn artefacts_are_redacted_renamed_or_left_out() {
    let world = World::new();
    let mut pass = world.pass();
    let binary = |held: &str| [&b"\0\x01"[..], held.as_bytes(), &b"\0"[..]].concat();
    let wide: Vec<u8> = token().bytes().flat_map(|byte| [byte, 0]).collect();
    let artefacts = [
        ("notes.txt".into(), format!("a {SECRET}").into_bytes()),
        (format!("{}.txt", token()), b"plain".to_vec()),
        ("left.bin".into(), binary("fine")),
        ("chosen.bin".into(), binary("fine")),
        ("known.bin".into(), binary(SECRET)),
        ("shaped.bin".into(), binary(&token())),
        ("wide.bin".into(), wide),
    ]
    .map(|(name, bytes): (String, Vec<u8>)| (name, ArtefactContent::Whole(bytes)))
    .into_iter()
    .chain([("gone.txt".to_string(), ArtefactContent::Unreadable)])
    .collect();
    let chosen = ["chosen.bin", "known.bin", "shaped.bin", "wide.bin"].map(str::to_string);
    let (shared, listed) = pass.artefacts(artefacts, &chosen);
    assert_eq!(
        shared,
        [
            ("notes.txt".to_string(), b"a [redacted]".to_vec()),
            // The name's token ends at the `.`, so the made name keeps the extension.
            ("artefact-1.txt".to_string(), b"plain".to_vec()),
            ("chosen.bin".to_string(), binary("fine")),
        ]
    );
    let included: Vec<(bool, bool)> = listed
        .iter()
        .map(|artefact| (artefact.binary, artefact.included))
        .collect();
    assert_eq!(
        included,
        [
            (false, true),
            (false, true),
            (true, false),
            (true, true),
            (true, false),
            (true, false),
            (true, false),
            (false, false),
        ]
    );
    assert_eq!(pass.refused, ["known.bin", "shaped.bin", "wide.bin"]);
    assert!(!serde_json::to_string(&listed).unwrap().contains(&token()));
    assert!(shared.iter().all(|(name, _)| !name.contains(&token())));
}

#[test]
fn a_binary_artefact_that_was_not_read_in_full_is_never_shared() {
    let world = World::new();
    let artefacts = vec![("photo.bin".to_string(), ArtefactContent::BinaryNotRead)];
    let (shared, listed) = world
        .pass()
        .artefacts(artefacts, &["photo.bin".to_string()]);
    assert!(shared.is_empty());
    assert!(listed[0].binary && !listed[0].included, "{listed:?}");
}

#[test]
fn an_artefact_is_chosen_by_its_own_name_or_the_one_shown_for_it() {
    let chosen = |name: &str| is_chosen(&[name.to_string()], 1, "photo.png");
    assert!(chosen("photo.png") && chosen("artefact-1.png") && chosen("artefact-1"));
    assert!(!chosen("artefact-0.png") && !chosen("artefact-10.png") && !chosen("photo"));
}

/// The constants whose names end in `_SECRET` in the `.rs` files under `dir`, as `(name, value)`;
/// one that is not a plain string has the value `None`. Tests are left out.
fn secret_constants(dir: &Path, found: &mut Vec<(String, Option<String>)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path: PathBuf = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                secret_constants(&path, found);
            }
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            for declared in text.split("const ").skip(1) {
                let name: String = declared
                    .chars()
                    .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
                    .collect();
                if !name.ends_with("_SECRET") || !declared[name.len()..].starts_with(':') {
                    continue;
                }
                let value = declared
                    .split(';')
                    .next()
                    .and_then(|declared| declared.split_once('='))
                    .and_then(|(_, value)| value.trim().strip_prefix('"')?.strip_suffix('"'));
                found.push((name, value.map(str::to_string)));
            }
        }
    }
}

/// The constants under `dir` that name a secret the known values would miss.
fn missed(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    secret_constants(dir, &mut found);
    found
        .into_iter()
        .filter(|(_, value)| {
            !value
                .as_deref()
                .is_some_and(|value| known::FIXED_NAMES.contains(&value))
        })
        .map(|(name, _)| name)
        .collect()
}

/// The session's Ratio key is in no store entry of its own: it is read from its sealed file.
#[test]
fn a_sessions_sealed_ratio_key_is_known() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    state.ratio_state().session_keys("s1").unwrap();
    let key = state.ratio_state().session_key_text("s1").unwrap().unwrap();
    let known = Known::collect(&state, "s1", &BTreeSet::new()).unwrap();
    assert!(known.is_in(&format!("printed {key} here")));
}

#[test]
fn every_secret_the_workspace_names_is_a_source() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = Vec::new();
    secret_constants(crates, &mut found);
    let mut names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_unstable();
    // The five there are now, so a scan that finds nothing cannot pass.
    for name in [
        "CLOUD_KEY_SECRET",
        "GITHUB_TOKEN_SECRET",
        "REMOTE_TOKEN_SECRET",
    ] {
        assert!(names.contains(&name), "{names:?}");
    }
    assert_eq!(
        names.iter().filter(|name| **name == "TOKEN_SECRET").count(),
        2
    );
    assert_eq!(
        missed(crates),
        Vec::<String>::new(),
        "add the new secret to export/redaction/known.rs, FIXED_NAMES"
    );
}

#[test]
fn a_new_secret_constant_that_is_no_source_is_noticed() {
    let workspace = tempfile::tempdir().unwrap();
    let source = workspace.path().join("new-crate").join("src");
    let tests = workspace.path().join("new-crate").join("tests");
    for folder in [&source, &tests] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let fixture = "pub const HUB_SECRET: &str = \"huggingface\";\n\
                   pub(crate) const NEW_SECRET: &str =\n    \"brand-new\";\n\
                   const MADE_SECRET: &str = concat!(\"a\", \"b\");\n\
                   const MAX_SECRET_BYTES: usize = 1;\n";
    std::fs::write(source.join("lib.rs"), fixture).unwrap();
    std::fs::write(tests.join("it.rs"), "const TEST_SECRET: &str = \"x\";").unwrap();
    assert_eq!(missed(workspace.path()), ["NEW_SECRET", "MADE_SECRET"]);
}

/// A short secret in a brief must not be confirmed by hashing guesses: no digest of the
/// unredacted text leaves with the session, and one task's events still match up.
#[test]
fn no_digest_of_redacted_text_is_exported() {
    use imperium_protocol::escalation::RejectionKind;
    let world = World::new();
    let brief = format!("log in with {SECRET} and report");
    // As the engine makes a lineage, and as anybody with a guess would.
    let lineage =
        imperium_api::encoding::hex(&Sha256::digest(format!("\n{brief}")))[..32].to_string();
    let closure = imperium_api::encoding::hex(&Sha256::digest(&brief));
    // In a sentence only: no field holds it.
    let imported = imperium_api::encoding::hex(&Sha256::digest(&lineage));
    let fingerprint = lineage[..16].to_string();
    let rejected = |count| {
        event(SessionEvent::AgentRejected {
            task_id: "t1".into(),
            kind: RejectionKind::ToolFailed,
            count,
            threshold: 2,
            lineage: lineage.clone(),
            turn: 1,
        })
    };
    let events = vec![
        event(SessionEvent::TaskSpawned {
            task_id: "t1".into(),
            brief: brief.clone(),
            model: "m".into(),
            title: String::new(),
            at_ms: None,
            profile: None,
            effort: None,
            parent_id: None,
        }),
        rejected(1),
        rejected(2),
        event(SessionEvent::Notice {
            message: format!("Its closure is {closure}."),
        }),
        event(SessionEvent::Notice {
            message: format!("authored:session/a ran contained (closure {imported})."),
        }),
        event(SessionEvent::ScopeEjected {
            scope: "7".into(),
            fingerprint: fingerprint.clone(),
        }),
        // Cut between two pieces of a streamed reply.
        delta(&format!("closure {}", &closure[..20])),
        delta(&closure[20..]),
        event(SessionEvent::HarnessApproved {
            name: "authored:session/a".into(),
            version: Some(1),
            closure_hash: closure.clone(),
            authority: imperium_protocol::session::HarnessAuthority {
                tools: Vec::new(),
                mode: "auto".into(),
                folders: Vec::new(),
                tokens: None,
                cost_usd: None,
            },
            decision: imperium_protocol::session::HarnessDecision::Once,
        }),
    ];
    let export = |events: &[AgentEvent]| {
        let mut pass = world.pass();
        pass.stand_ins = digests::stand_ins(&events).unwrap();
        serde_json::to_value(pass.events(events.to_vec()).unwrap()).unwrap()
    };
    let text = export(&events).to_string();
    assert!(!text.contains(SECRET), "{text}");
    for digest in [&lineage, &closure, &imported] {
        assert!(!text.contains(digest.as_str()), "{text}");
    }
    assert!(!text.contains(&closure[..20]), "{text}");
    let plain = format!(r#""fingerprint":"{fingerprint}""#);
    assert!(!text.contains(&plain), "{text}");
    let lineages: Vec<&str> = text
        .match_indices(r#""lineage":""#)
        .map(|(at, key)| &text[at + key.len()..][..32])
        .collect();
    assert_eq!(lineages.len(), 2, "{text}");
    assert_eq!(lineages[0], lineages[1]);
    // Another export salts them anew.
    assert!(!export(&events).to_string().contains(lineages[0]));
}

/// A fingerprint that starts a lineage must not take the lineage's first half and leave the rest.
#[test]
fn a_digest_that_starts_another_is_not_replaced_inside_it() {
    let long = "0123456789abcdeffedcba9876543210";
    let events = vec![
        event(SessionEvent::ScopeEjected {
            scope: "7".into(),
            fingerprint: long[..16].into(),
        }),
        event(SessionEvent::AgentRejected {
            task_id: "t1".into(),
            kind: imperium_protocol::escalation::RejectionKind::ToolFailed,
            count: 1,
            threshold: 2,
            lineage: long.into(),
            turn: 1,
        }),
    ];
    let mut text = format!("task {long}");
    digests::stand_ins(&events).unwrap().apply(&mut text);
    assert_eq!(text.len(), "task ".len() + long.len(), "{text}");
    assert!(!text.contains(&long[16..]), "{text}");
}

/// A name that neither parses nor is reserved would be dropped without a word, its value never
/// searched for.
#[test]
fn every_fixed_secret_name_is_one_that_is_loaded() {
    for name in known::FIXED_NAMES {
        assert!(
            name.parse::<imperium_config::SecretName>().is_ok()
                || imperium_config::reserved_secret(name),
            "{name}"
        );
    }
}

/// The keychain cannot list what it holds, so every name of Imperium's own must be asked for.
#[test]
fn every_reserved_secret_is_loaded_from_a_store_that_cannot_list() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    let device = state.devices().pair_for_tests(&"ab".repeat(32));
    let reserved: Vec<String> = FIXED_NAMES
        .iter()
        .filter(|name| imperium_config::reserved_secret(name))
        // The cloud's are loaded by their own reader.
        .filter(|name| **name != CLOUD_KEY_SECRET)
        .map(|name| name.to_string())
        .chain([format!("imperium.remote.push.{device}")])
        .collect();
    let value = |index: usize| format!("reserved-value-number-{index}");
    for (index, name) in reserved.iter().enumerate() {
        let name = imperium_config::SecretName::internal_owned(name.clone()).unwrap();
        state.secrets().store(&name, &value(index)).unwrap();
    }
    let known = Known::collect(&state, "s1", &BTreeSet::new()).unwrap();
    for (index, name) in reserved.iter().enumerate() {
        assert!(known.is_in(&value(index)), "{name} is not searched for");
    }
}

#[test]
fn the_token_of_a_server_saved_in_the_desktop_app_is_known() {
    let home = tempfile::tempdir().unwrap();
    let (url, pin) = (
        "wss://server.example/rpc",
        "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
    );
    let name = imperium_config::desktop_server_secret("box", url, pin).unwrap();
    let secrets = MemorySecrets::new();
    secrets.store(&name, "lanternquietferry").unwrap();
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let state =
        DaemonState::with_secrets(Paths::under(home.path()), settings, None, Arc::new(secrets));
    let folder = state.config_dir().join("desktop").join("servers");
    std::fs::create_dir_all(&folder).unwrap();
    let profile = serde_json::json!({
        "name": "box",
        "target": { "kind": "tls", "url": url, "pin": pin },
    });
    std::fs::write(folder.join("server-box.json"), profile.to_string()).unwrap();
    let known = Known::collect(&state, "s1", &BTreeSet::new()).unwrap();
    assert!(known.is_in("the token is lanternquietferry here"));
}

/// A folder of `workspaces.root` that is no environment's says nothing about memory, so one that
/// cannot be read stops no request; an environment's does, and the error names it.
#[test]
fn only_an_environments_unreadable_memory_refuses_a_hosted_request() {
    let home = tempfile::tempdir().unwrap();
    let state = state(home.path());
    let root = state.workspaces_root();
    // A folder in the file's place cannot be read as one.
    std::fs::create_dir_all(root.join("lost+found").join("Memory.md")).unwrap();
    let ask = || {
        let secrets = SessionSecrets {
            state: Arc::downgrade(&state),
            session_id: String::new(),
        };
        imperium_engine::text_for_hosted("hello", "cloudy:big", Arc::new(secrets))
    };
    assert_eq!(ask().unwrap(), "hello");

    let environment = state
        .environments()
        .create(serde_json::from_value(serde_json::json!({"name": "Harbour"})).unwrap())
        .unwrap();
    assert_eq!(ask().unwrap(), "hello", "it has no memory yet");
    let folder = root.join(&environment.id);
    std::fs::create_dir_all(folder.join("Memory.md")).unwrap();
    let error = ask().unwrap_err();
    assert!(error.contains("Harbour"), "{error}");
    assert!(error.contains(&environment.id), "{error}");
}
