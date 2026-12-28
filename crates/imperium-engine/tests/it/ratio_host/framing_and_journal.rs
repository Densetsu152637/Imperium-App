use super::*;

/// The pinned `ratio-lang` source Cargo fetched: its git checkout of the commit in
/// `harnesses/RATIO_REV`, under Cargo's home (`$CARGO_HOME`, else `~/.cargo`).
fn ratio_source() -> PathBuf {
    let rev = std::fs::read_to_string(harnesses_dir().join("RATIO_REV")).expect("RATIO_REV");
    let short: String = rev.trim().chars().take(7).collect();
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".cargo"))
        })
        .expect("Cargo's home");
    let checkouts = home.join("git").join("checkouts");
    std::fs::read_dir(&checkouts)
        .expect("Cargo's git checkouts")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("ratio-"))
        .map(|e| e.path().join(&short))
        .find(|dir| dir.join("conformance/framing/vectors.jsonl").is_file())
        .unwrap_or_else(|| panic!("no checkout of Ratio {short} under {}", checkouts.display()))
}

/// Every vector of the kinds Imperium's helpers implement (`defuse`, `label`, `data`, `task`)
/// passes against them, and against Ratio's own; the test prints the kinds it skips.
#[test]
fn imperiums_framing_helpers_pass_ratios_vectors() {
    use imperium_api::framing::ratio as framing;
    let path = ratio_source().join("conformance/framing/vectors.jsonl");
    let text = std::fs::read_to_string(&path).expect("the pinned vectors");
    let mut ran: BTreeMap<String, usize> = BTreeMap::new();
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).expect("a vector");
        let kind = v["kind"].as_str().unwrap_or_default().to_owned();
        let name = v["name"].as_str().unwrap_or_default();
        let s = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        let (ours, theirs) = match kind.as_str() {
            "defuse" => (
                framing::defuse(&s("text")),
                ratio::interp::prompt::framing::defuse(&s("text"), &s("own")),
            ),
            "label" => (
                framing::clean_label(&s("label")),
                ratio::interp::prompt::framing::clean_label(&s("label"), "data"),
            ),
            "data" => (
                framing::frame_data(&s("label"), &s("text")),
                ratio::interp::prompt::framing::frame_data(&s("label"), &s("text")),
            ),
            "task" => (
                framing::frame_task(&s("text")),
                ratio::interp::prompt::framing::frame_task(&s("text")),
            ),
            "render" => {
                // The system message: the `system` sections joined with blank lines.
                let systems: Vec<String> = v["sections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["system"].as_str().map(str::to_owned))
                    .collect();
                let refs: Vec<&str> = systems.iter().map(String::as_str).collect();
                let ours = framing::join_sections(&refs);
                let expect = v["expect"]["system"].as_str().unwrap_or_default();
                assert_eq!(ours, expect, "vector {name} (render, system join)");
                *ran.entry(kind).or_default() += 1;
                continue;
            }
            _ => {
                *skipped.entry(kind).or_default() += 1;
                continue;
            }
        };
        let expect = s("expect");
        assert_eq!(ours, expect, "vector {name} ({kind})");
        assert_eq!(theirs, expect, "Ratio's own helper, vector {name}");
        *ran.entry(kind).or_default() += 1;
    }
    println!("framing vectors run: {ran:?}; skipped (Ratio's renderer): {skipped:?}");
    for kind in ["defuse", "label", "data", "task", "render"] {
        assert!(
            ran.get(kind).is_some_and(|n| *n > 0),
            "no `{kind}` vector ran"
        );
    }
}

// ---- the store journal ----

const KEEPER: &str = r#"meta { name: "keeper", version: "0.1.0", description: "RatioHost test probe: package state and a session cache" }

state: { count: Int } = { count: 0 }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let s = state.update(|s| { count: s.count + 1 })
  let big = cached("big{s.count}", || text.join(["xxxxxxxxxx" for i in 0..60000], ""), scope: session)
  { text: "{s.count} {text.len(big)}", status: ReplyStatus.done }
}
"#;

/// Runs KEEPER's turn on `store` and journals the batch.
fn keep(rt: &tokio::runtime::Runtime, program: &Program, store: &mut AgentStore) -> String {
    let host = host_with(rt, session_scope(), Vec::new());
    let input = TurnInput {
        message: "again".to_owned(),
        index: 0,
        resumed: false,
    };
    let outcome = ratio::block_on(run_turn_with(
        &host,
        program,
        &input,
        Limits::default(),
        CancelToken::new(),
        TurnExtras {
            store: Some(store.store()),
            tape: None,
        },
    ))
    .expect("the turn starts");
    store.commit().expect("journalled");
    outcome.reply.expect("replies").text
}

fn sorted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    lines
}

/// A journal holding these batches and head.
fn journal_of(batches: &[Batch], head: Option<&Head>) -> Arc<MemoryJournal> {
    let journal = Arc::new(MemoryJournal::default());
    for b in batches {
        journal.append(b).unwrap();
    }
    if let Some(head) = head {
        journal.set_head("root", head).unwrap();
    }
    journal
}

/// Two turns that write state and a cached entry the 1 MiB cap forces out: both batches are
/// journalled, the second with the `evict` record; a resumed store equals the original's
/// snapshot; and a journal that does not match its head restores nothing.
#[test]
fn the_store_journal_restores_what_it_held_and_nothing_once_tampered() {
    let rt = runtime();
    let program = probe("keeper", KEEPER);
    let keys = Keys::derive(&[7; 32]);
    let journal = Arc::new(MemoryJournal::default());
    let (mut store, notice) =
        AgentStore::open(&keys, journal.clone() as Arc<dyn StoreJournal>, "root").unwrap();
    assert_eq!(notice, None, "a fresh store");
    assert_eq!(keep(&rt, &program, &mut store), "1 600000");
    assert_eq!(keep(&rt, &program, &mut store), "2 600000");
    let batches = journal.lines().clone();
    assert_eq!(batches.len(), 2);
    assert_eq!((batches[0].epoch, batches[1].epoch), (1, 2));
    assert!(
        batches[1]
            .records
            .iter()
            .any(|r| r.contains(r#""ratio":"evict""#)),
        "the second batch evicts the first entry: {:?}",
        batches[1]
            .records
            .iter()
            .map(|r| &r[..r.len().min(80)])
            .collect::<Vec<_>>()
    );
    let head = journal.head("root").expect("a head");
    assert_eq!(head.epoch, 2);
    let original = sorted(store.store().snapshot());

    // Resumed from the journal: the same store.
    let (resumed, notice) =
        AgentStore::open(&keys, journal_of(&batches, Some(&head)), "root").unwrap();
    assert_eq!(notice, None);
    assert_eq!(sorted(resumed.store().snapshot()), original);

    // A crash between the journal write and the head update: one batch past the head.
    let behind = Head {
        chain: head.chain.clone(),
        epoch: 1,
        mac: batches[0].mac.clone(),
    };
    let crashed = journal_of(&batches, Some(&behind));
    let (resumed, notice) =
        AgentStore::open(&keys, crashed.clone() as Arc<dyn StoreJournal>, "root").unwrap();
    assert_eq!(notice, None);
    assert_eq!(sorted(resumed.store().snapshot()), original);
    assert_eq!(
        crashed.head("root").map(|h| h.epoch),
        Some(2),
        "the head advanced"
    );

    // Every other mismatch restores nothing.
    let mut replaced = batches.clone();
    replaced[1].records.pop();
    let cases: Vec<(&str, Vec<Batch>, Option<Head>)> = vec![
        (
            "a dropped batch",
            vec![batches[1].clone()],
            Some(head.clone()),
        ),
        (
            "reordered batches",
            vec![batches[1].clone(), batches[0].clone()],
            Some(head.clone()),
        ),
        ("a replaced batch", replaced, Some(head.clone())),
        (
            "a journal truncated to its first batch",
            vec![batches[0].clone()],
            Some(head.clone()),
        ),
        ("the head deleted", batches.clone(), None),
    ];
    for (case, kept, head) in cases {
        let (resumed, notice) =
            AgentStore::open(&keys, journal_of(&kept, head.as_ref()), "root").unwrap();
        assert_eq!(notice.as_deref(), Some(DISCARDED), "{case}");
        assert!(resumed.store().snapshot().is_empty(), "{case}");
    }
    // Another session's key verifies nothing.
    let (_, notice) = AgentStore::open(
        &Keys::derive(&[8; 32]),
        journal_of(&batches, Some(&head)),
        "root",
    )
    .unwrap();
    assert_eq!(notice.as_deref(), Some(DISCARDED));
}
