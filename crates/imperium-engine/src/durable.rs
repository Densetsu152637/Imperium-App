//! Files that are replaced whole and must survive the daemon dying while they are written.
//!
//! A file is never written in place. The new content goes to a sibling (`<name>.tmp`), is
//! flushed to the disk, and is then renamed over the file, so a reader finds the old content or
//! the new, never a torn mix. With `keep_previous` the content the file had before is kept as
//! `<name>.prev`, to read when the file itself turns out damaged.
//!
//! Reading tries the file, then an unfinished replacement, then the previous copy
//! ([`load`]). The states a crash can leave, and what is read in each:
//!
//! | crash                              | on disk                         | read          |
//! | ---------------------------------- | ------------------------------- | ------------- |
//! | while the sibling is written       | file, torn `.tmp`               | file          |
//! | before the file is set aside       | file, whole `.tmp`              | file          |
//! | between the two renames            | `.prev`, whole `.tmp`, no file  | `.tmp`        |
//! | after the second rename            | file, `.prev`                   | file          |
//!
//! A file that cannot be read with no copy that can is reported as damaged and left exactly as
//! it is: nothing here ever writes to, renames or removes a file it could not read, except
//! [`set_aside`], which the caller uses once a good copy was read in its place.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The sibling a replacement is written to before it takes the file's place.
const UNFINISHED: &str = "tmp";
/// The sibling that keeps what the file held before its last replacement.
const PREVIOUS: &str = "prev";
/// The sibling a file that could not be read is moved to once another copy was read instead.
const DAMAGED: &str = "damaged";

/// How often a rename that another program blocks is tried again (Windows), and the pause
/// between tries. A virus scanner or the search indexer opens a new file for a moment without
/// sharing it for deletion, and the rename over it then fails although nothing is wrong.
const RENAME_TRIES: u32 = 5;
const RENAME_PAUSE: std::time::Duration = std::time::Duration::from_millis(15);

/// `<path>.<suffix>`, beside `path`. The suffix goes after the whole name, so the sibling of a
/// `.json` file is not itself read as one.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

/// The files [`replace`] and [`set_aside`] may leave beside `path`, for whoever deletes `path`
/// for good.
pub(crate) fn siblings(path: &Path) -> [PathBuf; 3] {
    [UNFINISHED, PREVIOUS, DAMAGED].map(|suffix| sibling(path, suffix))
}

/// Renames `from` over `to`. On Windows a rename another program blocks for a moment is tried
/// again a few times.
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            // Access denied (5) and sharing violation (32): the file is open elsewhere.
            Err(error)
                if cfg!(windows)
                    && tries < RENAME_TRIES
                    && matches!(error.raw_os_error(), Some(5 | 32)) =>
            {
                tries += 1;
                std::thread::sleep(RENAME_PAUSE);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Flushes the directory entry of `path` on systems where a rename is durable only then. A
/// failure is ignored: the content is safe either way, only the name may be the old one after a
/// power cut.
fn sync_parent(path: &Path) {
    #[cfg(unix)]
    {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Replaces the content of `path` with `bytes`: written beside it, flushed to the disk, then
/// renamed over it. With `keep_previous` the content `path` held before stays as its `.prev`
/// sibling. On an error `path` holds what it held before, or, when the error struck between the
/// two renames, is missing with its content in both siblings (which [`load`] reads).
pub(crate) fn replace(path: &Path, bytes: &[u8], keep_previous: bool) -> std::io::Result<()> {
    let unfinished = sibling(path, UNFINISHED);
    {
        let mut file = File::create(&unfinished)?;
        file.write_all(bytes)?;
        // To the disk before any rename: a renamed file whose content is still in the cache is
        // empty after a power cut.
        file.sync_all()?;
    }
    if keep_previous {
        match rename_over(path, &sibling(path, PREVIOUS)) {
            Ok(()) => {}
            // The first content the file ever gets has no previous one.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            // The older previous copy stays, which is still a good one.
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not keep the previous copy");
            }
        }
    }
    rename_over(&unfinished, path)?;
    sync_parent(path);
    Ok(())
}

/// Which copy [`load`] read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// The file itself.
    Current,
    /// A whole replacement that had not taken the file's place yet: newer than the file.
    Unfinished,
    /// What the file held before its last replacement.
    Previous,
}

/// What [`load`] found.
#[derive(Debug)]
pub(crate) enum Loaded<T> {
    /// Neither the file nor a previous copy exists: it was never written.
    Missing,
    /// A copy that could be read, and which one. `damage` says why the file itself could not,
    /// when another copy was read in its place.
    Good {
        value: T,
        source: Source,
        damage: Option<String>,
    },
    /// The file or its previous copy exists and no copy can be read: why. Nothing was changed.
    Damaged(String),
}

/// Reads `path` through `parse`: the file, else a whole unfinished replacement, else the
/// previous copy. Nothing is written. A torn `.tmp` alone is no damage: it is the trace of a
/// write that never finished, of a file that did not exist before.
pub(crate) fn load<T>(path: &Path, parse: impl Fn(&[u8]) -> Result<T, String>) -> Loaded<T> {
    let mut damage: Option<String> = None;
    for (file, source) in [
        (path.to_path_buf(), Source::Current),
        (sibling(path, UNFINISHED), Source::Unfinished),
        (sibling(path, PREVIOUS), Source::Previous),
    ] {
        let failure = match std::fs::read(&file) {
            Ok(bytes) => match parse(&bytes) {
                Ok(value) => {
                    return Loaded::Good {
                        value,
                        source,
                        damage,
                    };
                }
                Err(error) => error,
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => error.to_string(),
        };
        // The first failure of a copy that counts is the reason told.
        if source != Source::Unfinished && damage.is_none() {
            damage = Some(format!("{}: {failure}", file.display()));
        }
    }
    match damage {
        Some(damage) => Loaded::Damaged(damage),
        None => Loaded::Missing,
    }
}

/// Moves a file that could not be read out of the way, to its `.damaged` sibling, after another
/// copy was read in its place: the next [`replace`] would otherwise keep the damaged file as the
/// previous copy, over the good one. A missing file is fine.
pub(crate) fn set_aside(path: &Path) {
    match rename_over(path, &sibling(path, DAMAGED)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not set the damaged file aside");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> Result<String, String> {
        let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
        // Whole content ends with a full stop here; anything else is torn.
        if text.ends_with('.') {
            Ok(text.to_owned())
        } else {
            Err("torn".into())
        }
    }

    fn read(path: &Path) -> (String, Source) {
        match load(path, text) {
            Loaded::Good { value, source, .. } => (value, source),
            other => panic!("not readable: {other:?}"),
        }
    }

    #[test]
    fn a_replaced_file_holds_the_new_content_and_keeps_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        assert!(matches!(load(&path, text), Loaded::Missing));

        replace(&path, b"one.", true).unwrap();
        assert_eq!(read(&path), ("one.".into(), Source::Current));
        let [unfinished, previous, _] = siblings(&path);
        assert!(!unfinished.exists(), "the sibling took the file's place");
        assert!(!previous.exists(), "the first content has no previous one");

        replace(&path, b"two.", true).unwrap();
        replace(&path, b"three.", true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"three.");
        assert_eq!(std::fs::read(&previous).unwrap(), b"two.");
        assert!(!unfinished.exists());
        // The siblings are not read as JSON files of their own.
        assert!(
            siblings(&path)
                .iter()
                .all(|path| path.extension().is_some_and(|ext| ext != "json"))
        );
    }

    #[test]
    fn without_a_previous_copy_only_the_file_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("root.turn");
        replace(&path, b"one.", false).unwrap();
        replace(&path, b"two.", false).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two.");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Each state a crash can leave during a replacement reads as the newest whole content.
    #[test]
    fn every_state_a_crash_leaves_reads_as_whole_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        let [unfinished, previous, _] = siblings(&path);

        // While the sibling is written: the file is untouched.
        std::fs::write(&path, "old.").unwrap();
        std::fs::write(&unfinished, "ne").unwrap();
        assert_eq!(read(&path), ("old.".into(), Source::Current));

        // The sibling is whole, the file not yet set aside: the file still counts.
        std::fs::write(&unfinished, "new.").unwrap();
        assert_eq!(read(&path), ("old.".into(), Source::Current));

        // Between the two renames: the file is gone, the whole sibling is the newest content.
        std::fs::rename(&path, &previous).unwrap();
        assert_eq!(read(&path), ("new.".into(), Source::Unfinished));

        // The next replacement goes through from there.
        replace(&path, b"newer.", true).unwrap();
        assert_eq!(read(&path), ("newer.".into(), Source::Current));
        assert!(!unfinished.exists());
    }

    #[test]
    fn a_torn_file_reads_as_its_previous_copy_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        replace(&path, b"one.", true).unwrap();
        replace(&path, b"two.", true).unwrap();
        // Cut short, as a write in place that a crash interrupted leaves it.
        std::fs::write(&path, "tw").unwrap();

        let Loaded::Good {
            value,
            source,
            damage,
        } = load(&path, text)
        else {
            panic!("the previous copy is good");
        };
        assert_eq!((value.as_str(), source), ("one.", Source::Previous));
        let damage = damage.expect("the reason is told");
        assert!(
            damage.contains("s.messages.json") && damage.contains("torn"),
            "{damage}"
        );
        // Reading changed nothing.
        assert_eq!(std::fs::read(&path).unwrap(), b"tw");

        // Set aside, the damaged file no longer takes the good copy's place at the next write.
        set_aside(&path);
        let [_, previous, damaged] = siblings(&path);
        assert_eq!(std::fs::read(&damaged).unwrap(), b"tw");
        replace(&path, b"three.", true).unwrap();
        assert_eq!(std::fs::read(&previous).unwrap(), b"one.");
        assert_eq!(read(&path), ("three.".into(), Source::Current));
    }

    #[test]
    fn a_file_with_no_good_copy_is_damaged_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        std::fs::write(&path, "garbage").unwrap();
        let Loaded::Damaged(reason) = load(&path, text) else {
            panic!("no copy can be read");
        };
        assert!(reason.contains("torn"), "{reason}");
        assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // A damaged previous copy does not make a damaged file readable either.
        let [_, previous, _] = siblings(&path);
        std::fs::write(&previous, "also garbage").unwrap();
        assert!(matches!(load(&path, text), Loaded::Damaged(_)));
        assert_eq!(std::fs::read(&previous).unwrap(), b"also garbage");
    }

    /// A first write that never finished leaves only a torn sibling: there is no file to be
    /// damaged, so the reader starts as if nothing had been written.
    #[test]
    fn a_torn_sibling_alone_is_a_file_that_was_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        let [unfinished, _, _] = siblings(&path);
        std::fs::write(&unfinished, "on").unwrap();
        assert!(matches!(load(&path, text), Loaded::Missing));
        replace(&path, b"one.", true).unwrap();
        assert_eq!(read(&path), ("one.".into(), Source::Current));
    }

    /// The cost of keeping a long conversation on disk at every round, for the record of the
    /// change that added it. Not a pass/fail test of speed: it prints what it measured.
    ///
    /// ```text
    /// cargo test -p imperium-engine --lib durable::tests::the_cost_of_keeping -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "a measurement; run it by name with --ignored --nocapture"]
    fn the_cost_of_keeping_a_long_conversation_at_every_round() {
        use std::hash::{Hash, Hasher};
        use std::time::Instant;

        use imperium_api::ChatMessage;

        const ROUNDS: usize = 40;
        let dir = tempfile::tempdir().unwrap();
        let median = |mut times: Vec<f64>| {
            times.sort_by(f64::total_cmp);
            times[times.len() / 2]
        };
        println!(
            "messages | bytes on disk | serialise ms | hash ms | write+flush+rename ms | total ms"
        );
        // A short, a long and a very long conversation: about 2 KB of tool output a message.
        for messages in [200_usize, 2_000, 8_000] {
            let output = "a line of tool output that stands for a file's text\n".repeat(40);
            let conversation: Vec<ChatMessage> = (0..messages)
                .map(|index| ChatMessage::Tool {
                    tool_call_id: format!("call-{index}"),
                    content: format!("{index}: {output}"),
                })
                .collect();
            let spans = std::collections::HashMap::new();
            let path = dir.path().join(format!("{messages}.turn"));
            let (mut serialise, mut hash, mut write) = (Vec::new(), Vec::new(), Vec::new());
            let mut size = 0;
            for _ in 0..ROUNDS {
                let started = Instant::now();
                let bytes =
                    serde_json::to_vec(&crate::stored::store(&conversation, &spans)).unwrap();
                serialise.push(started.elapsed().as_secs_f64() * 1e3);
                let started = Instant::now();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                bytes.hash(&mut hasher);
                std::hint::black_box(hasher.finish());
                hash.push(started.elapsed().as_secs_f64() * 1e3);
                let started = Instant::now();
                replace(&path, &bytes, false).unwrap();
                write.push(started.elapsed().as_secs_f64() * 1e3);
                size = bytes.len();
            }
            let (serialise, hash, write) = (median(serialise), median(hash), median(write));
            println!(
                "{messages:>8} | {size:>13} | {serialise:>12.2} | {hash:>7.2} | {write:>21.2} | {:>8.2}",
                serialise + hash + write
            );
        }
    }
}
