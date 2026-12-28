use imperium_api::time::unix_ms;
use imperium_protocol::initiative::{Initiative, SuggestionStatus, WorkSuggestion};

use super::run::ago;
use super::suggestions::prune;
use super::*;

fn book() -> InitiativeBook {
    InitiativeBook {
        inner: Arc::new(Inner {
            path: None,
            book: Mutex::new(File::default()),
            live: Mutex::new(Live::default()),
            slots: Mutex::default(),
            writing: Mutex::new(()),
        }),
    }
}

fn a_review(max: u32) -> Review {
    Review {
        message: String::new(),
        closing: false,
        mode: Initiative::Suggest,
        max_suggestions: max,
        added: 0,
        digest_given: false,
        digest_attempted: false,
        session_id: "s".into(),
        started: false,
        reply: String::new(),
        done: None,
    }
}

fn review(book: &InitiativeBook, max: u32) {
    assert!(book.begin_review("e", a_review(max)));
}

fn suggest(book: &InitiativeBook, title: &str) -> Result<WorkSuggestion, String> {
    book.add_suggestion(
        "e",
        title.into(),
        "do it".into(),
        "why".into(),
        "PLAN.md".into(),
    )
}

#[test]
fn suggestions_exist_only_during_a_review_and_not_twice() {
    let book = book();
    assert!(
        suggest(&book, "Tidy")
            .unwrap_err()
            .contains("no initiative review")
    );
    review(&book, 2);
    let first = suggest(&book, "Tidy the roadmap").unwrap();
    assert!(
        suggest(&book, "tidy  the roadmap!")
            .unwrap_err()
            .contains("already")
    );
    // The refused repeat did not use up the review's share.
    suggest(&book, "Critique the memory design").unwrap();
    assert!(
        suggest(&book, "A third")
            .unwrap_err()
            .contains("may make 2")
    );
    // Handled work is not suggested again for a week.
    assert!(book.close_suggestion("e", &first.id, SuggestionStatus::Dismissed, None));
    assert!(book.take_review("e").is_some());
    review(&book, 2);
    assert!(
        suggest(&book, "Tidy the roadmap")
            .unwrap_err()
            .contains("already")
    );
    assert_eq!(book.snapshot("e").suggestions.len(), 2);
}

#[test]
fn the_issues_a_review_was_shown_are_sources_only_while_it_runs() {
    let book = book();
    // No review: nothing is noted.
    book.set_forge_refs("e", HashSet::from(["o/r#1".to_string()]));
    assert!(!book.is_forge_ref("e", "o/r#1"));
    review(&book, 3);
    book.set_forge_refs("e", HashSet::from(["o/r#1".to_string()]));
    assert!(book.is_forge_ref("e", " O/R#1 "));
    assert!(!book.is_forge_ref("e", "o/r#2"));
    assert!(!book.is_forge_ref("other", "o/r#1"));
    assert!(book.take_review("e").is_some());
    assert!(!book.is_forge_ref("e", "o/r#1"));
}

#[test]
fn started_sessions_are_limited_per_day_and_at_once() {
    let book = book();
    let first = book.begin_start("e", 2, 1).unwrap();
    assert_eq!(book.running("e"), 1);
    // A slot taken counts toward the day before it has a session.
    assert_eq!(book.started_today("e"), 1);
    assert!(
        book.begin_start("e", 2, 1)
            .unwrap_err()
            .contains("still running")
    );
    let guard = first.commit("s1");
    drop(guard);
    assert_eq!(book.running("e"), 0);
    // A ticket dropped without a session gives its slot back and does not count.
    drop(book.begin_start("e", 2, 1).unwrap());
    assert_eq!(book.started_today("e"), 1);
    let second = book.begin_start("e", 2, 1).unwrap();
    drop(second.commit("s2"));
    assert_eq!(book.started_today("e"), 2);
    assert!(book.begin_start("e", 2, 1).unwrap_err().contains("today"));
    // Another agent has its own allowance.
    assert!(book.begin_start("other", 2, 1).is_ok());
}

#[test]
fn a_report_is_known_by_its_message_id_until_it_is_answered() {
    let book = book();
    assert!(!book.is_report("e", "q1"), "nothing registered");
    book.register_report("e", "q1");
    book.register_report("e", "q2");
    assert!(book.is_report("e", "q1") && book.is_report("e", "q2"));
    assert!(
        !book.is_report("e", "q3"),
        "another message is not a report"
    );
    assert!(!book.is_report("other", "q1"), "reports are per agent");
    // Recently registered ones are kept even when neither queued nor running (the message
    // may be on its way); old ones that nothing waits for are forgotten.
    book.keep_reports("e", &[]);
    assert!(book.is_report("e", "q1"));
    lock(&book.inner.book)
        .agents
        .get_mut("e")
        .unwrap()
        .reports
        .iter_mut()
        .for_each(|report| report.at = unix_ms().saturating_sub(REPORT_GRACE_MS + 1));
    book.keep_reports("e", &["q2".to_string()]);
    assert!(!book.is_report("e", "q1"));
    assert!(book.is_report("e", "q2"), "still queued");
}

#[test]
fn reports_and_the_review_marker_survive_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("initiative.json");
    let first = InitiativeBook::load(path.clone());
    first.register_report("e", "q7");
    first.set_review_marker("e", Some("session-1"));
    let second = InitiativeBook::load(path);
    assert!(second.is_report("e", "q7"));
    assert_eq!(second.review_marker("e").as_deref(), Some("session-1"));
    second.set_review_marker("e", None);
    assert_eq!(second.review_marker("e"), None);
}

#[test]
fn a_deleted_agent_is_not_recreated_by_a_late_write() {
    let book = book();
    review(&book, 2);
    suggest(&book, "Tidy").unwrap();
    book.forget_agent("e");
    book.finish_review("e", 5, true, Some("late".into()));
    book.postpone_review("e", 7);
    let snapshot = book.snapshot("e");
    assert!(snapshot.last_review_at.is_none() && snapshot.suggestions.is_empty());
    assert!(suggest(&book, "Again").is_err());
    assert!(book.begin_start("e", 2, 1).is_err());
    assert!(!book.is_reviewing("e"));
}

#[test]
fn the_file_is_written_whole_and_an_unreadable_one_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("initiative.json");
    let first = InitiativeBook::load(path.clone());
    assert!(first.begin_review("e", a_review(2)));
    suggest(&first, "Tidy the roadmap").unwrap();
    drop(first);
    // No temporary file is left, and the suggestion survives a reload.
    assert!(!dir.path().join("initiative.json.tmp").exists());
    let second = InitiativeBook::load(path.clone());
    assert_eq!(second.snapshot("e").suggestions.len(), 1);
    drop(second);

    std::fs::write(&path, "{ not json").unwrap();
    let third = InitiativeBook::load(path.clone());
    assert!(third.snapshot("e").suggestions.is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("initiative.json.unreadable")).unwrap(),
        "{ not json",
        "the damaged file is kept, not overwritten"
    );
}

#[test]
fn user_chat_counts_for_a_while() {
    let book = book();
    assert!(!book.chatted_within("e", 60_000));
    book.note_user_chat("e", unix_ms());
    assert!(book.chatted_within("e", 60_000));
    assert!(!book.chatted_within("e", 0));
    book.note_user_chat("e", unix_ms().saturating_sub(120_000));
    assert!(!book.chatted_within("e", 60_000));
}

#[test]
fn a_review_may_only_read_search_and_record() {
    for tool in [
        "read_file",
        "grep",
        "suggest_work",
        "work_digest",
        "start_session",
    ] {
        assert!(REVIEW_TOOLS.contains(&tool), "{tool}");
    }
    for tool in [
        "write_file",
        "edit_file",
        "run_command",
        "web_fetch",
        "web_search",
        "memory_remember",
        "memory_edit",
        "memory_forget",
        "install_extension",
        "set_model_card",
        "activate_plugin",
        "browser_navigate",
        "generate_image",
    ] {
        assert!(!REVIEW_TOOLS.contains(&tool), "{tool}");
    }
}

#[test]
fn a_source_is_named_in_the_brief_once() {
    assert_eq!(
        with_source("Improve my timeline", Some("docs/backlog.md#next")),
        "Improve my timeline\n\n(From docs/backlog.md#next.)"
    );
    let cited = "Do item 3 of docs/backlog.md";
    assert_eq!(with_source(cited, Some("docs/backlog.md")), cited);
    assert_eq!(with_source("x", None), "x");
}

#[test]
fn only_open_and_the_latest_handled_suggestions_are_kept() {
    let mut list: Vec<WorkSuggestion> = (0..30)
        .map(|n| WorkSuggestion {
            id: format!("s{n}"),
            title: format!("t{n}"),
            prompt: String::new(),
            reason: String::new(),
            source: String::new(),
            created_at: 1000 + n,
            status: if n < 25 {
                SuggestionStatus::Dismissed
            } else {
                SuggestionStatus::Open
            },
            session_id: None,
        })
        .collect();
    prune(&mut list, 2000);
    assert_eq!(
        list.iter()
            .filter(|s| s.status == SuggestionStatus::Open)
            .count(),
        5
    );
    assert_eq!(list.len(), 5 + KEEP_CLOSED);
}

#[test]
fn ages_are_worded_by_size() {
    let now = 10 * DAY_MS;
    assert_eq!(ago(now, now), "just now");
    assert_eq!(ago(now, now - 60_000), "just now");
    assert_eq!(ago(now, now - 2 * 60_000), "2 min ago");
    assert_eq!(ago(now, now - 119 * 60_000), "119 min ago");
    assert_eq!(ago(now, now - 120 * 60_000), "2 h ago");
    assert_eq!(ago(now, now - 2879 * 60_000), "47 h ago");
    assert_eq!(ago(now, now - 2880 * 60_000), "2 d ago");
    assert_eq!(ago(now, now + 5), "just now");
}

#[test]
fn titles_compare_by_letters_and_digits_only() {
    assert_eq!(normal("Tidy  the roadmap!"), "tidytheroadmap");
    assert_eq!(normal("ÄB-1"), "äb1");
    assert_eq!(normal("--"), "");
}

#[test]
fn a_digest_is_kept_only_during_a_review() {
    let book = book();
    let refused = book.set_digest("e", "s".into(), Vec::new()).unwrap_err();
    assert_eq!(
        refused,
        "no initiative review is running; send a reminder only when the daemon asks for one"
    );
    review(&book, 1);
    book.set_digest("e", "left".into(), Vec::new()).unwrap();
    assert_eq!(book.snapshot("e").digest.unwrap().summary, "left");
    assert!(book.take_review("e").unwrap().digest_given);
    book.forget_agent("e");
    assert_eq!(
        book.set_digest("e", "s".into(), Vec::new()).unwrap_err(),
        "this agent was deleted"
    );
}

#[test]
fn the_session_limits_say_which_one_is_reached() {
    let book = book();
    let first = book.begin_start("e", 2, 1).unwrap();
    assert_eq!(
        book.begin_start("e", 2, 1).unwrap_err(),
        "1 session(s) you started are still running (initiative.max_concurrent); wait for a report"
    );
    let guard = first.commit("s1");
    assert_eq!(book.running("e"), 1);
    drop(guard);
    let second = book.begin_start("e", 2, 1).unwrap();
    drop(second.commit("s2"));
    assert_eq!(
        book.begin_start("e", 2, 5).unwrap_err(),
        "2 session(s) were started on your initiative today (initiative.max_sessions_per_day); suggest the rest with suggest_work"
    );
    assert_eq!(book.started_today("e"), 2);
}

#[test]
fn a_book_written_before_review_timeouts_were_counted_loads() {
    let book: super::AgentBook = serde_json::from_str("{}").unwrap();
    assert_eq!(book.timeouts, 0);
}

#[test]
fn a_run_of_timeouts_is_counted_until_a_review_succeeds() {
    let book = book();
    assert_eq!(book.note_timeout("e"), 1);
    book.finish_review("e", 1, false, Some("it timed out".into()));
    assert_eq!(book.note_timeout("e"), 2);
    book.finish_review("e", 2, false, None);
    assert_eq!(book.timeouts("e"), 0);
    assert_eq!(book.note_timeout("e"), 1);
}

#[test]
fn a_proposed_note_waits_for_the_user_and_survives_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("initiative.json");
    let first = InitiativeBook::load(path.clone());
    first.propose_note("e", "from a web page", "m1", 2).unwrap();
    let second = InitiativeBook::load(path);
    let waiting = second.note_proposals("e");
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].source, "m1");
    // Nothing is in the notes, so in no prompt, until the user accepts it.
    let notes = crate::agent_store::notes::load(dir.path(), "e").unwrap();
    assert!(crate::agent_store::notes::framed(&notes).is_none());
    let keep = |proposal: &imperium_protocol::agents::NoteProposal, labels: u32| {
        crate::agent_store::notes::append(
            dir.path(),
            "e",
            100,
            &proposal.text,
            Some(proposal.source.clone()),
            labels,
        )
    };
    second
        .decide_note("e", &waiting[0].id, Some(&keep))
        .unwrap();
    assert!(second.note_proposals("e").is_empty());
    let notes = crate::agent_store::notes::load(dir.path(), "e").unwrap();
    let (text, labels) = crate::agent_store::notes::framed(&notes).unwrap();
    assert!(text.contains("from a web page"));
    assert_eq!(labels, 2);
}

#[test]
fn a_forge_suggestion_read_back_marks_that_conversation_for_good() {
    let book = book();
    review(&book, 3);
    let own = suggest(&book, "From a file").unwrap();
    book.set_digest("e", "tidy up".into(), Vec::new()).unwrap();
    assert!(book.snapshot("e").own_digest);
    book.set_forge_refs("e", Default::default());
    let theirs = suggest(&book, "From an issue").unwrap();
    book.set_digest("e", "as the issue says".into(), Vec::new())
        .unwrap();
    assert!(!book.snapshot("e").own_digest);
    assert!(book.suggested_from_forge("e", &theirs.id));
    assert!(!book.suggested_from_forge("e", &own.id));
    book.take_review("e");
    book.read_back("e", &own.id, "chat");
    assert!(!book.session_read_forge("e", "chat"));
    book.read_back("e", &theirs.id, "chat");
    review(&book, 3);
    book.take_review("e");
    assert!(book.session_read_forge("e", "chat"));
    // A review runs in a session of its own, which has not read it.
    review(&book, 3);
    assert!(!book.forge_shown("e"));
}

#[test]
fn a_suggestion_written_from_forge_text_stays_withheld_after_its_review() {
    let book = book();
    review(&book, 2);
    let own = suggest(&book, "From a file").unwrap();
    book.set_forge_refs("e", Default::default());
    let theirs = suggest(&book, "From an issue").unwrap();
    assert!(!book.withheld_from("e", &theirs.id, true), "its own review");
    book.take_review("e");
    assert!(book.withheld_from("e", &theirs.id, true));
    assert!(
        !book.withheld_from("e", &theirs.id, false),
        "the user's turn"
    );
    assert!(!book.withheld_from("e", &own.id, true));
}
