use super::*;

#[tokio::test]
async fn utf16_files_with_a_byte_order_mark_are_read_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(
        "one\r\ntwo \u{e9}\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    std::fs::write(dir.path().join("log.txt"), bytes).unwrap();
    let read = read_file(&workspace, "log.txt", None, None).await.unwrap();
    assert_eq!(read, "     1\tone\n     2\ttwo \u{e9}\n");
    // BOM-less UTF-16 is valid UTF-8 full of NULs: binary, not garbage.
    let bomless: Vec<u8> = "hello\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    std::fs::write(dir.path().join("nobom.txt"), bomless).unwrap();
    assert!(matches!(
        read_file(&workspace, "nobom.txt", None, None).await,
        Err(ToolError::Invalid(_))
    ));
    std::fs::write(dir.path().join("bin.dat"), [0xFFu8, 0x00, 0x80]).unwrap();
    assert!(matches!(
        read_file(&workspace, "bin.dat", None, None).await,
        Err(ToolError::Invalid(_))
    ));

    // Big endian, and an odd byte count that is said to be dropped.
    let mut big = vec![0xFE, 0xFF];
    big.extend("hi\n".encode_utf16().flat_map(u16::to_be_bytes));
    std::fs::write(dir.path().join("be.txt"), &big).unwrap();
    let read = read_file(&workspace, "be.txt", None, None).await.unwrap();
    assert_eq!(read, "     1\thi\n");
    big.push(0x41);
    std::fs::write(dir.path().join("odd.txt"), &big).unwrap();
    let read = read_file(&workspace, "odd.txt", None, None).await.unwrap();
    assert!(
        read.starts_with("[note: the file ends in a lone byte"),
        "{read}"
    );
    assert!(read.contains("     1\thi\n"), "{read}");
}

#[tokio::test]
async fn a_latin1_file_reads_lossily_with_a_note_and_a_folder_points_to_list_dir() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    std::fs::write(dir.path().join("old.txt"), b"caf\xE9\n").unwrap();
    let read = read_file(&workspace, "old.txt", None, None).await.unwrap();
    assert!(
        read.starts_with("[note: the file is not valid UTF-8"),
        "{read}"
    );
    assert!(read.contains("Do not rewrite the file"), "{read}");
    assert!(read.contains("caf\u{fffd}"), "{read}");

    std::fs::create_dir(dir.path().join("src")).unwrap();
    let Err(ToolError::Invalid(message)) = read_file(&workspace, "src", None, None).await else {
        panic!("a directory is not a file");
    };
    assert!(
        message.contains("is a directory; use list_dir"),
        "{message}"
    );
}

#[tokio::test]
async fn a_long_line_or_a_long_file_is_cut_at_the_character_budget() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    // One minified line far past the budget: its start is shown, cut by characters.
    std::fs::write(dir.path().join("min.js"), "\u{e9}".repeat(300_000)).unwrap();
    let read = read_file(&workspace, "min.js", None, None).await.unwrap();
    assert!(read.starts_with("     1\t\u{e9}"));
    assert!(read.contains("[truncated:"));
    assert!(read.chars().count() < MAX_READ_CHARS + 300);
    // Many long lines stop at the budget too (a limit above the default line cap).
    let lines = "y".repeat(99) + "\n";
    std::fs::write(dir.path().join("many.txt"), lines.repeat(2000)).unwrap();
    let read = read_file(&workspace, "many.txt", None, Some(2000))
        .await
        .unwrap();
    assert!(read.contains("[lines 1-"), "{read}");
    assert!(
        read.contains("-character read budget; use offset="),
        "{read}"
    );
    assert!(read.chars().count() < MAX_READ_CHARS + 200);
    let small = read_file(&workspace, "many.txt", Some(1), Some(2))
        .await
        .unwrap();
    assert!(!small.contains("[truncated:"));
}

#[test]
fn a_hosted_model_with_an_unknown_window_reads_the_full_budget() {
    // Unknown window (a local model): the small default.
    assert_eq!(read_budget(None, None), DEFAULT_READ_BUDGET);
    // Unknown window on a hosted model: the engine passes the assumed hosted window.
    assert_eq!(
        read_budget(None, Some(HOSTED_UNKNOWN_WINDOW_TOKENS)),
        MAX_READ_CHARS
    );
}

#[tokio::test]
async fn a_read_with_the_hosted_window_is_not_cut_at_the_local_default() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let lines = "z".repeat(99)
        + "
";
    std::fs::write(dir.path().join("big.txt"), lines.repeat(900)).unwrap();
    let local = read_file_in(&workspace, "big.txt", None, None, None)
        .await
        .unwrap();
    assert!(local.contains("32000-character read budget"), "{local}");
    let hosted = read_file_in(
        &workspace,
        "big.txt",
        None,
        None,
        Some(HOSTED_UNKNOWN_WINDOW_TOKENS),
    )
    .await
    .unwrap();
    assert!(!hosted.contains("read budget"), "{hosted}");
    assert!(hosted.contains("   900	"), "{hosted}");
}

/// Many `edit_file` calls that each insert a line before a marker all land: each takes the
/// file's lock around its read and its write.
#[tokio::test]
async fn concurrent_edits_of_one_file_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = std::sync::Arc::new(Workspace::new(dir.path()).unwrap());
    write_file(
        &workspace, "log.txt", "END
",
    )
    .await
    .unwrap();
    let mut tasks = Vec::new();
    for number in 0..40 {
        let workspace = std::sync::Arc::clone(&workspace);
        tasks.push(tokio::spawn(async move {
            edit_file(
                &workspace,
                "log.txt",
                "END",
                &format!(
                    "line {number}
END"
                ),
                false,
            )
            .await
            .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let text = std::fs::read_to_string(dir.path().join("log.txt")).unwrap();
    for number in 0..40 {
        assert!(
            text.contains(&format!(
                "line {number}
"
            )),
            "line {number} was lost"
        );
    }
    let key = file_locks::key_for(&dir.path().join("log.txt")).unwrap();
    assert!(
        !file_locks::holds(&key),
        "the lock table still holds the file"
    );
}

/// A tool that has found its file's key but not yet taken the lock holds nothing (an approval
/// that waits is the same: the lock is taken inside the tool, after it), so anything else may
/// lock the file meanwhile.
#[tokio::test]
async fn a_tool_before_its_lock_holds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = std::sync::Arc::new(Workspace::new(dir.path()).unwrap());
    std::fs::write(
        dir.path().join("held.txt"),
        "a
",
    )
    .unwrap();
    let key = file_locks::key_for(&dir.path().join("held.txt")).unwrap();
    let hook = hooks::install("before_lock", "held.txt");
    let tool = tokio::spawn({
        let workspace = std::sync::Arc::clone(&workspace);
        async move { edit_file(&workspace, "held.txt", "a", "b", false).await }
    });
    hook.arrived().await;
    let guard = file_locks::lock_within(&key, std::time::Duration::from_secs(2))
        .await
        .expect("the file is free while the tool is parked before its lock");
    hook.release();
    // The tool now waits for the lock this test holds, and goes on when it is let go.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!tool.is_finished());
    drop(guard);
    tool.await.unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("held.txt")).unwrap(),
        "b
"
    );
}

/// An `edit_file` whose target is swapped for another inside file between computing the key
/// and taking the lock opens again, sees the new final path and retries with the right key.
#[tokio::test]
async fn a_target_swapped_before_the_lock_is_taken_is_found_again() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    for folder in ["one", "two"] {
        std::fs::create_dir(base.join(folder)).unwrap();
        std::fs::write(
            base.join(folder).join("f.txt"),
            "x
",
        )
        .unwrap();
    }
    // A folder link (on Windows a junction, which needs no privilege) stands for either.
    let point_at = |target: &str| -> bool {
        let link = base.join("swap");
        if std::fs::remove_file(&link).is_err() {
            let _ = std::fs::remove_dir(&link);
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, &link).is_ok()
        }
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(base.join(target))
                .output()
                .is_ok_and(|output| output.status.success())
        }
    };
    if !point_at("one") {
        eprintln!("skipped: no link could be made here");
        return;
    }
    let workspace = std::sync::Arc::new(Workspace::new(base).unwrap());
    let unique = base.file_name().unwrap().to_string_lossy().into_owned();
    let hook = hooks::install("before_lock", &unique);
    let tool = tokio::spawn({
        let workspace = std::sync::Arc::clone(&workspace);
        async move { edit_file(&workspace, "swap/f.txt", "x", "y", false).await }
    });
    hook.arrived().await;
    assert!(point_at("two"));
    hook.release();
    tool.await.unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(base.join("two/f.txt")).unwrap(),
        "y
"
    );
    assert_eq!(
        std::fs::read_to_string(base.join("one/f.txt")).unwrap(),
        "x
"
    );
}

#[tokio::test]
async fn write_read_edit_and_list_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();

    write_file(&workspace, "src/lib.rs", "fn a() {}\nfn b() {}\n")
        .await
        .unwrap();
    let read = read_file(&workspace, "src/lib.rs", Some(2), Some(1))
        .await
        .unwrap();
    assert_eq!(read, "     2\tfn b() {}\n");

    edit_file(&workspace, "src/lib.rs", "fn b", "fn c", false)
        .await
        .unwrap();
    let text = std::fs::read_to_string(dir.path().join("src/lib.rs")).unwrap();
    assert_eq!(text, "fn a() {}\nfn c() {}\n");

    assert_eq!(list_dir(&workspace, ".", None).await.unwrap(), "src/");
    assert_eq!(list_dir(&workspace, "src", None).await.unwrap(), "lib.rs");
}

#[tokio::test]
async fn tools_use_every_folder_of_the_environment_and_nothing_else() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(second.path().join("notes.txt"), "from the second folder\n").unwrap();
    std::fs::write(outside.path().join("secret.txt"), "no").unwrap();
    let workspace = Workspace::new(first.path())
        .unwrap()
        .with_folders([second.path()])
        .unwrap();

    let notes = second
        .path()
        .join("notes.txt")
        .to_string_lossy()
        .to_string();
    let read = read_file(&workspace, &notes, None, None).await.unwrap();
    assert!(read.contains("from the second folder"), "{read}");
    let written = second.path().join("out.txt").to_string_lossy().to_string();
    write_file(&workspace, &written, "made").await.unwrap();
    assert_eq!(
        std::fs::read_to_string(second.path().join("out.txt")).unwrap(),
        "made"
    );

    let secret = outside
        .path()
        .join("secret.txt")
        .to_string_lossy()
        .to_string();
    assert!(matches!(
        read_file(&workspace, &secret, None, None).await,
        Err(ToolError::OutsideWorkspace(_))
    ));
    let planted = outside.path().join("new.txt").to_string_lossy().to_string();
    assert!(matches!(
        write_file(&workspace, &planted, "x").await,
        Err(ToolError::OutsideWorkspace(_))
    ));
    assert!(!outside.path().join("new.txt").exists());
}

#[tokio::test]
async fn read_only_grants_refuse_writes_and_edits() {
    use imperium_api::{PathGrant, PathMode};
    let project = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let toolchain = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(toolchain.path().join("rustc.txt"), "1.89\n").unwrap();
    std::fs::create_dir(project.path().join("vendor")).unwrap();
    std::fs::write(project.path().join("vendor").join("lib.rs"), "old\n").unwrap();
    let grant = |path: &std::path::Path, mode| PathGrant {
        path: path.to_string_lossy().to_string(),
        mode,
    };
    let workspace = Workspace::new(project.path()).unwrap().with_grants(&[
        grant(cache.path(), PathMode::ReadWrite),
        grant(toolchain.path(), PathMode::Read),
        // A read-only grant inside a folder makes that part read-only.
        grant(&project.path().join("vendor"), PathMode::Read),
        grant(&outside.path().join("missing"), PathMode::Read),
    ]);
    assert_eq!(workspace.grants().len(), 3, "a missing path is skipped");

    let file = |dir: &std::path::Path, name: &str| dir.join(name).to_string_lossy().to_string();
    let read = read_file(&workspace, &file(toolchain.path(), "rustc.txt"), None, None)
        .await
        .unwrap();
    assert!(read.contains("1.89"));
    assert!(
        list_dir(&workspace, &toolchain.path().to_string_lossy(), None)
            .await
            .is_ok()
    );
    assert!(matches!(
        write_file(&workspace, &file(toolchain.path(), "rustc.txt"), "x").await,
        Err(ToolError::ReadOnly(_))
    ));
    assert!(matches!(
        write_file(&workspace, &file(toolchain.path(), "new/file.txt"), "x").await,
        Err(ToolError::ReadOnly(_))
    ));
    assert!(matches!(
        edit_file(
            &workspace,
            &file(toolchain.path(), "rustc.txt"),
            "1.89",
            "2",
            false
        )
        .await,
        Err(ToolError::ReadOnly(_))
    ));
    assert_eq!(
        std::fs::read_to_string(toolchain.path().join("rustc.txt")).unwrap(),
        "1.89\n"
    );
    assert!(matches!(
        edit_file(&workspace, "vendor/lib.rs", "old", "new", false).await,
        Err(ToolError::ReadOnly(_))
    ));
    assert!(
        read_file(&workspace, "vendor/lib.rs", None, None)
            .await
            .is_ok()
    );
    write_file(&workspace, "src/main.rs", "fn main() {}")
        .await
        .unwrap();

    write_file(&workspace, &file(cache.path(), "registry/index"), "x")
        .await
        .unwrap();
    assert!(cache.path().join("registry").join("index").exists());
    assert!(matches!(
        read_file(&workspace, &file(outside.path(), "x"), None, None).await,
        Err(ToolError::OutsideWorkspace(_))
    ));
}

#[tokio::test]
async fn edits_must_match_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    write_file(&workspace, "a.txt", "x x").await.unwrap();
    assert!(matches!(
        edit_file(&workspace, "a.txt", "x", "y", false).await,
        Err(ToolError::Invalid(message)) if message.contains("2 times")
    ));
    assert!(matches!(
        edit_file(&workspace, "a.txt", "z", "y", false).await,
        Err(ToolError::Invalid(_))
    ));
    // Refused edits change nothing.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "x x"
    );
    // A unique match is replaced, as before.
    write_file(&workspace, "b.txt", "x z").await.unwrap();
    edit_file(&workspace, "b.txt", "x", "y", false)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "y z"
    );
}

#[tokio::test]
async fn edit_file_matches_an_lf_old_string_in_a_crlf_file_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    std::fs::write(dir.path().join("c.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
    edit_file(&workspace, "c.txt", "one\ntwo", "1\n2\n2b", false)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("c.txt")).unwrap(),
        b"1\r\n2\r\n2b\r\nthree\r\n"
    );
    // An LF file keeps its LF endings.
    std::fs::write(dir.path().join("l.txt"), "one\ntwo\n").unwrap();
    edit_file(&workspace, "l.txt", "one\ntwo", "1\n2", false)
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path().join("l.txt")).unwrap(), b"1\n2\n");
}

#[tokio::test]
async fn replace_all_changes_every_occurrence_and_still_refuses_no_match() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    write_file(&workspace, "a.txt", "x x\nx").await.unwrap();
    let result = edit_file(&workspace, "a.txt", "x", "y", true)
        .await
        .unwrap();
    assert!(result.contains("(3 replacements)"), "{result}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "y y\ny"
    );
    // No match is still an error with replace_all, and changes nothing.
    assert!(matches!(
        edit_file(&workspace, "a.txt", "z", "w", true).await,
        Err(ToolError::Invalid(message)) if message.contains("not found")
    ));
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "y y\ny"
    );
    // The default error points at replace_all.
    write_file(&workspace, "c.txt", "p p").await.unwrap();
    let Err(ToolError::Invalid(message)) = edit_file(&workspace, "c.txt", "p", "r", false).await
    else {
        panic!("two matches without replace_all");
    };
    assert!(message.contains("replace_all"), "{message}");
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("row {n}\n")).collect()
}

/// A window big enough that the character budget is the 100,000-character ceiling.
const BIG_WINDOW: Option<u64> = Some(1_000_000);

#[tokio::test]
async fn a_read_without_a_limit_stops_at_the_default_line_cap_with_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    std::fs::write(dir.path().join("big.txt"), numbered(5000)).unwrap();
    let read = read_file_in(&workspace, "big.txt", None, None, BIG_WINDOW)
        .await
        .unwrap();
    assert!(read.contains("  2000\trow 2000\n"), "{read}");
    assert!(!read.contains("row 2001"), "{read}");
    assert!(
        read.contains("[lines 1-2000 of 5000; use offset=2001 to read more]"),
        "{read}"
    );
    // Following the note reads the next page, and the last page has no note.
    let next = read_file_in(&workspace, "big.txt", Some(2001), None, BIG_WINDOW)
        .await
        .unwrap();
    assert!(next.starts_with("  2001\trow 2001\n"), "{next}");
    assert!(next.contains("[lines 2001-4000 of 5000; use offset=4001 to read more]"));
    let last = read_file_in(&workspace, "big.txt", Some(4001), None, BIG_WINDOW)
        .await
        .unwrap();
    assert!(last.contains("  5000\trow 5000\n"), "{last}");
    assert!(!last.contains("[lines"), "{last}");
}

#[tokio::test]
async fn the_character_budget_follows_the_window_and_stops_on_a_whole_line() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    // 400 lines of 400 characters; each numbered line is 408 characters.
    let line = "x".repeat(400);
    std::fs::write(dir.path().join("wide.txt"), format!("{line}\n").repeat(400)).unwrap();
    // A small window gets the 8,000-character floor: 19 whole lines fit, the 20th does not.
    let small = read_file_in(&workspace, "wide.txt", None, None, Some(8_000))
        .await
        .unwrap();
    assert!(small.contains("    19\t"), "{small}");
    assert!(!small.contains("    20\t"), "{small}");
    assert!(
        small.ends_with(
            "[lines 1-19 of 400; stopped at the 8000-character read budget; use offset=20 to read more]\n"
        ),
        "{small}"
    );
    // Without a known window the budget is 32,000 characters: 78 lines.
    let unknown = read_file_in(&workspace, "wide.txt", None, None, None)
        .await
        .unwrap();
    assert!(
        unknown.contains("[lines 1-78 of 400; stopped at the 32000-character read budget; use offset=79 to read more]"),
        "{unknown}"
    );
    // A window of 160,000 tokens gives 80,000 characters.
    let large = read_file_in(&workspace, "wide.txt", None, None, Some(160_000))
        .await
        .unwrap();
    assert!(large.contains("; stopped at the 80000-character read budget; use offset="));
    // An explicit limit keeps the ceiling whatever the window.
    let limited = read_file_in(&workspace, "wide.txt", None, Some(400), Some(8_000))
        .await
        .unwrap();
    assert!(limited.contains("stopped at the 100000-character read budget"));
    // The next offset the note gives continues exactly where the read stopped.
    let next = read_file_in(&workspace, "wide.txt", Some(20), None, Some(8_000))
        .await
        .unwrap();
    assert!(next.starts_with("    20\t"), "{next}");
}

#[tokio::test]
async fn one_line_past_the_budget_points_to_grep() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    std::fs::write(dir.path().join("min.js"), "z".repeat(50_000) + "\nnext\n").unwrap();
    let read = read_file_in(&workspace, "min.js", None, None, Some(8_000))
        .await
        .unwrap();
    assert!(read.starts_with("     1\tzzz"), "{read}");
    assert!(
        read.ends_with(
            "[truncated: line 1 is longer than the 8000-character read budget; use grep to find the part you need]\n"
        ),
        "{read}"
    );
}

#[tokio::test]
async fn an_explicit_limit_and_offset_read_that_range_with_a_note_when_more_remains() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    std::fs::write(dir.path().join("f.txt"), numbered(40)).unwrap();
    let read = read_file(&workspace, "f.txt", Some(10), Some(5))
        .await
        .unwrap();
    assert!(read.starts_with("    10\trow 10\n"), "{read}");
    assert!(read.contains("    14\trow 14\n"), "{read}");
    assert!(!read.contains("row 15"), "{read}");
    assert!(read.contains("[lines 10-14 of 40; use offset=15 to read more]"));
    // A range that reaches the end, and a whole small file, carry no note.
    let tail = read_file(&workspace, "f.txt", Some(38), Some(10))
        .await
        .unwrap();
    assert!(!tail.contains("[lines"), "{tail}");
    let whole = read_file(&workspace, "f.txt", None, None).await.unwrap();
    assert_eq!(whole, numbered_lines(40));
    // Past the end says how long the file is.
    let past = read_file(&workspace, "f.txt", Some(99), None)
        .await
        .unwrap();
    assert_eq!(past, "[no lines in that range; the file has 40]");
}

fn numbered_lines(count: usize) -> String {
    (1..=count).map(|n| format!("{n:>6}\trow {n}\n")).collect()
}

#[tokio::test]
async fn list_dir_pages_a_long_folder_and_leaves_a_short_one_alone() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    for n in 0..620 {
        std::fs::write(dir.path().join(format!("f{n:04}.txt")), "").unwrap();
    }
    let first = list_dir(&workspace, ".", None).await.unwrap();
    assert!(first.starts_with("f0000.txt\n"), "{first}");
    assert!(first.contains("f0499.txt\n"), "{first}");
    assert!(!first.contains("f0500.txt"), "{first}");
    assert!(first.ends_with("[entries 1-500 of 620; use offset=500 to see more]"));
    let second = list_dir(&workspace, ".", Some(500)).await.unwrap();
    assert!(second.starts_with("f0500.txt\n"), "{second}");
    assert!(second.contains("f0619.txt"), "{second}");
    assert!(!second.contains("use offset"), "{second}");
    let past = list_dir(&workspace, ".", Some(900)).await.unwrap();
    assert_eq!(past, "[no entries past offset 900 (620 in all)]");
}

/// A link whose target does not exist yet is part of the path, not a name to create inside
/// the folder: a write through it (as the file or as a folder on the way) is refused and
/// nothing appears where it points.
#[cfg(unix)]
#[tokio::test]
async fn write_file_refuses_dangling_links_out_of_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path().join("planted.txt"), dir.path().join("file"))
        .unwrap();
    std::os::unix::fs::symlink(outside.path().join("new"), dir.path().join("folder")).unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    // Resolving is refused already, for every tool that resolves before writing.
    assert!(workspace.resolve_writable("file").is_err());
    assert!(workspace.resolve_writable("folder/f.txt").is_err());
    assert!(write_file(&workspace, "file", "x").await.is_err());
    assert!(write_file(&workspace, "folder/f.txt", "x").await.is_err());
    assert!(!outside.path().join("planted.txt").exists());
    assert!(!outside.path().join("new").exists());
}

/// A link swapped in for the file after every check ran is not followed: the write and the
/// edit fail and the file it points at keeps its contents.
#[cfg(unix)]
#[tokio::test]
async fn writes_refuse_a_link_swapped_in_after_the_checks() {
    for edit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target.txt");
        std::fs::write(&target, "kept x").unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let workspace = std::sync::Arc::new(Workspace::new(dir.path()).unwrap());
        let unique = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let hook = hooks::install("before_write", &unique);
        let tool = tokio::spawn({
            let workspace = std::sync::Arc::clone(&workspace);
            async move {
                if edit {
                    edit_file(&workspace, "a.txt", "x", "y", false).await
                } else {
                    write_file(&workspace, "a.txt", "y").await
                }
            }
        });
        hook.arrived().await;
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&target, &file).unwrap();
        hook.release();
        assert!(tool.await.unwrap().is_err(), "edit: {edit}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept x");
    }
}

/// The same with a folder on the way swapped for a link: the handle the write opened is
/// checked against the workspace before anything is truncated.
#[cfg(unix)]
#[tokio::test]
async fn writes_refuse_a_folder_swapped_for_a_link_after_the_checks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("a.txt");
    std::fs::write(&target, "kept").unwrap();
    let folder = dir.path().join("sub");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), "x").unwrap();
    let workspace = std::sync::Arc::new(Workspace::new(dir.path()).unwrap());
    let unique = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let hook = hooks::install("before_write", &unique);
    let tool = tokio::spawn({
        let workspace = std::sync::Arc::clone(&workspace);
        async move { write_file(&workspace, "sub/a.txt", "y").await }
    });
    hook.arrived().await;
    std::fs::rename(&folder, dir.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path(), &folder).unwrap();
    hook.release();
    assert!(tool.await.unwrap().is_err());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
}

/// A second name for a guarded file (a hard link a confined command made inside the workspace)
/// is not written: the permission floor ran on this name, not on the guarded one.
#[cfg(unix)]
#[tokio::test]
async fn writes_refuse_a_file_with_another_hard_link() {
    for edit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".claude");
        std::fs::create_dir(&config).unwrap();
        let guarded = config.join("settings.json");
        std::fs::write(&guarded, "kept x").unwrap();
        std::fs::hard_link(&guarded, dir.path().join("link.txt")).unwrap();
        let workspace = Workspace::new(dir.path()).unwrap();
        let outcome = if edit {
            edit_file(&workspace, "link.txt", "x", "y", false).await
        } else {
            write_file(&workspace, "link.txt", "y").await
        };
        assert!(outcome.is_err(), "edit: {edit}");
        assert_eq!(std::fs::read_to_string(&guarded).unwrap(), "kept x");
    }
}

/// A folder on the way swapped for a link to another place inside the workspace (project
/// configuration, which the floor only asks about) is refused too, not only one that leaves the
/// workspace: the floor ran on the requested name.
#[cfg(unix)]
#[tokio::test]
async fn writes_refuse_a_folder_swapped_for_a_link_to_project_config() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join(".claude");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("settings.json"), "kept").unwrap();
    let folder = dir.path().join("sub");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("settings.json"), "x").unwrap();
    let workspace = std::sync::Arc::new(Workspace::new(dir.path()).unwrap());
    let unique = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let hook = hooks::install("before_write", &unique);
    let tool = tokio::spawn({
        let workspace = std::sync::Arc::clone(&workspace);
        async move { write_file(&workspace, "sub/settings.json", "y").await }
    });
    hook.arrived().await;
    std::fs::rename(&folder, dir.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(&config, &folder).unwrap();
    hook.release();
    assert!(tool.await.unwrap().is_err());
    assert_eq!(
        std::fs::read_to_string(config.join("settings.json")).unwrap(),
        "kept"
    );
}

/// Starts a write (or an edit) of `path` in `workspace`, parks it after every check ran, lets
/// `swap` change the folders, and returns what the tool then did.
#[cfg(target_os = "linux")]
async fn write_after_swap(
    workspace: Workspace,
    path: &'static str,
    edit: bool,
    needle: &str,
    swap: impl FnOnce(),
) -> Result<String, ToolError> {
    let workspace = std::sync::Arc::new(workspace);
    let hook = hooks::install("before_write", needle);
    let tool = tokio::spawn({
        let workspace = std::sync::Arc::clone(&workspace);
        async move {
            if edit {
                edit_file(&workspace, path, "x", "y", false).await
            } else {
                write_file(&workspace, path, "y").await
            }
        }
    });
    hook.arrived().await;
    swap();
    hook.release();
    tool.await.unwrap()
}

/// On a file system where case matters, a folder on the way swapped for a link to a folder
/// outside the workspace whose path differs from the checked one only in case is another
/// place: the write is refused and that folder's file keeps its contents.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn writes_refuse_a_folder_swapped_for_a_link_to_a_case_twin_outside() {
    for edit in [false, true] {
        let base = tempfile::tempdir().unwrap();
        let inside = base.path().join("ws");
        let twin = base.path().join("WS");
        std::fs::create_dir_all(inside.join("sub")).unwrap();
        std::fs::create_dir_all(twin.join("sub")).unwrap();
        std::fs::write(inside.join("sub").join("a.txt"), "x").unwrap();
        std::fs::write(twin.join("sub").join("a.txt"), "kept x").unwrap();
        let workspace = Workspace::new(&inside).unwrap();
        let needle = base.path().to_string_lossy().into_owned();
        let outcome = write_after_swap(workspace, "sub/a.txt", edit, &needle, || {
            std::fs::rename(inside.join("sub"), inside.join("moved")).unwrap();
            std::os::unix::fs::symlink(twin.join("sub"), inside.join("sub")).unwrap();
        })
        .await;
        assert!(
            matches!(outcome, Err(ToolError::OutsideWorkspace(_))),
            "edit: {edit}: {outcome:?}"
        );
        assert_eq!(
            std::fs::read_to_string(twin.join("sub").join("a.txt")).unwrap(),
            "kept x"
        );
    }
}

/// The same inside the workspace: a folder swapped for a link to the case twin of a folder the
/// file tools refuse to write is refused, and the refused folder's file is not written.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn writes_refuse_a_folder_swapped_for_a_link_to_a_refused_case_twin() {
    for edit in [false, true] {
        let base = tempfile::tempdir().unwrap();
        let inside = base.path().join("ws");
        let refused = inside.join(".cfg");
        let other = inside.join(".Cfg");
        std::fs::create_dir_all(&refused).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(refused.join("x.md"), "kept x").unwrap();
        std::fs::write(other.join("x.md"), "x").unwrap();
        imperium_policy::permissions::refuse_writes_under(&refused);
        let workspace = Workspace::new(&inside).unwrap();
        let needle = base.path().to_string_lossy().into_owned();
        let outcome = write_after_swap(workspace, ".Cfg/x.md", edit, &needle, || {
            std::fs::rename(&other, inside.join("moved")).unwrap();
            std::os::unix::fs::symlink(&refused, &other).unwrap();
        })
        .await;
        assert!(outcome.is_err(), "edit: {edit}: {outcome:?}");
        assert_eq!(
            std::fs::read_to_string(refused.join("x.md")).unwrap(),
            "kept x"
        );
    }
}

/// A path whose final name is the one it was checked by, case and all, still opens: the write
/// and the edit land, and a place only compares equal to itself where case matters.
#[tokio::test]
async fn writes_open_a_path_reached_in_the_same_case() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Sub")).unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    write_file(&workspace, "Sub/A.txt", "x").await.unwrap();
    edit_file(&workspace, "Sub/A.txt", "x", "y", false)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("Sub").join("A.txt")).unwrap(),
        "y"
    );
    let place = dir.path().join("Sub").join("A.txt");
    assert!(file_locks::same_place(&place, &place));
    let twin = dir.path().join("sub").join("a.txt");
    assert_eq!(
        file_locks::same_place(&place, &twin),
        cfg!(any(windows, target_os = "macos"))
    );
}

#[tokio::test]
async fn an_edit_answers_with_the_changed_region_as_read_file_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    write_file(&workspace, "a.txt", "one\ntwo\nthree\nfour\nfive\nsix\n")
        .await
        .unwrap();
    let result = edit_file(&workspace, "a.txt", "four", "FOUR\n4b", false)
        .await
        .unwrap();
    assert_eq!(
        result,
        "edited a.txt\n     2\ttwo\n     3\tthree\n     4\tFOUR\n     5\t4b\n     6\tfive\n     7\tsix\n"
    );
}

#[tokio::test]
async fn replace_all_shows_the_count_and_each_place() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let text: String = (1..=30)
        .map(|n| if n % 14 == 1 { "old\n" } else { "-\n" })
        .collect();
    write_file(&workspace, "a.txt", &text).await.unwrap();
    let result = edit_file(&workspace, "a.txt", "old", "newer", true)
        .await
        .unwrap();
    assert!(
        result.starts_with("edited a.txt (3 replacements)\n"),
        "{result}"
    );
    for line in [1, 15, 29] {
        assert!(result.contains(&format!("{line:>6}\tnewer\n")), "{result}");
    }
}

#[tokio::test]
async fn rewriting_a_file_says_how_many_lines_changed() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace::new(dir.path()).unwrap();
    let first = write_file(&workspace, "a.txt", "a\nb\nc\n").await.unwrap();
    assert_eq!(first, "wrote 6 bytes to a.txt");
    let again = write_file(&workspace, "a.txt", "a\nB\nc\n").await.unwrap();
    assert_eq!(again, "wrote 6 bytes to a.txt (1 line changed)");
}

#[tokio::test]
async fn a_write_over_a_file_changed_since_the_read_is_refused() {
    let dir = std::env::temp_dir().join(format!("stale-write-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("f.txt");
    std::fs::write(&file, "one\n").unwrap();
    let base = Workspace::new(&dir).unwrap();
    let a = base.clone().with_edit_tracking(true, true);

    // Never read, and a new file: as before.
    write_file(&a, "f.txt", "two\n").await.unwrap();
    write_file(&a, "new.txt", "x\n").await.unwrap();

    read_file(&a, "f.txt", None, None).await.unwrap();
    std::fs::write(&file, "user\n").unwrap();
    a.record_user_save(&file);
    let why = write_file(&a, "f.txt", "three\n")
        .await
        .unwrap_err()
        .to_string();
    assert!(why.contains("saved by the user in the editor"), "{why}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "user\n");
    // An edit applies to the saved text and leaves the record stale.
    edit_file(&a, "f.txt", "user", "USER", false).await.unwrap();
    assert!(write_file(&a, "f.txt", "three\n").await.is_err());
    read_file(&a, "f.txt", None, None).await.unwrap();
    edit_file(&a, "f.txt", "USER", "user", false).await.unwrap();
    write_file(&a, "f.txt", "three\n").await.unwrap();

    // A change by a command carries no user wording; a new agent has read nothing.
    std::fs::write(&file, "formatted\n").unwrap();
    let why = write_file(&a, "f.txt", "x\n")
        .await
        .unwrap_err()
        .to_string();
    assert!(!why.contains("user in the editor"), "{why}");
    write_file(&a.with_owner("sub"), "f.txt", "sub\n")
        .await
        .unwrap();
    // Without the check, and after a restart, the write passes.
    write_file(&base, "f.txt", "y\n").await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
