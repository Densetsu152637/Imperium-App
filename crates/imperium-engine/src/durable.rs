//! Files that are replaced whole and must survive the daemon dying while they are written.
//!
//! A file is never written in place. The new content goes to a sibling (`<name>.tmp`), is
//! flushed to the disk, and is then renamed over the file, so a reader finds the old content or
//! the new, never a torn mix. With `keep_previous` the content the file had before is kept as
//! `<name>.prev`, to offer when the file itself turns out damaged.
//!
//! Reading tries the file, then a whole unfinished replacement ([`load`]). The previous copy is
//! older than what the file held, so it is never read unasked: it is reported with the damage,
//! for the caller to offer. The states a crash can leave, and what is read in each:
//!
//! | crash                              | on disk                         | read          |
//! | ---------------------------------- | ------------------------------- | ------------- |
//! | while the sibling is written       | file, torn `.tmp`               | file          |
//! | before the file is set aside       | file, whole `.tmp`              | file          |
//! | between the two renames            | `.prev`, whole `.tmp`, no file  | `.tmp`        |
//! | after the second rename            | file, `.prev`                   | file          |
//!
//! Only content that does not parse is damage. A read that fails (a file another program holds,
//! a disk error) is tried again and then returned as an error, and nothing is renamed for it.
//! A damaged file is left exactly as it is: nothing here writes to, renames or removes it,
//! except [`set_aside`], which moves it to a name of its own once the caller reads other content
//! in its place, and never over another file.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The sibling a replacement is written to before it takes the file's place.
const UNFINISHED: &str = "tmp";
/// The sibling that keeps what the file held before its last replacement.
const PREVIOUS: &str = "prev";
/// The sibling a file that could not be parsed is moved to once other content takes its place.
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

/// The files [`replace`] and the first [`set_aside`] leave beside `path`.
#[cfg(test)]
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
}

/// What [`load`] found.
#[derive(Debug)]
pub(crate) enum Loaded<T> {
    /// Neither the file nor any copy exists: it was never written.
    Missing,
    /// The newest whole content, and where it was read. `damage` says why the file itself could
    /// not be parsed when a whole replacement was read in its place (nothing is lost by that).
    Good {
        value: T,
        /// Read by the tests only.
        #[cfg_attr(not(test), allow(dead_code))]
        source: Source,
        damage: Option<String>,
    },
    /// The file cannot be parsed (or is gone while a previous copy is there), and no newer whole
    /// content exists: why, and the previous copy when that one can be parsed. The previous copy
    /// is older than what the file held, so it is the caller's to offer, never read unasked.
    /// Nothing was changed.
    Damaged { reason: String, previous: Option<T> },
}

/// How often a read that fails for another reason than a missing file is tried again, and the
/// pause between tries: another program may hold the file for a moment.
const READ_TRIES: u32 = 5;
const READ_PAUSE: std::time::Duration = std::time::Duration::from_millis(20);

/// The bytes of `path`; `None` when it does not exist. Any other failure is tried again a few
/// times and then returned: a file that could not be read is not a damaged file.
fn read_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) if tries < READ_TRIES => {
                tries += 1;
                std::thread::sleep(READ_PAUSE);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Reads `path` through `parse`: the file, else a whole unfinished replacement. Nothing is
/// written or renamed. Only content that does not parse counts as damage: a read that fails
/// (the file is locked, the disk errs) is tried again and then returned as the error it is. A
/// torn `.tmp` alone is no damage: it is the trace of a write that never finished.
///
/// # Errors
///
/// When the file or one of its copies exists and cannot be read.
pub(crate) fn load<T>(
    path: &Path,
    parse: impl Fn(&[u8]) -> Result<T, String>,
) -> std::io::Result<Loaded<T>> {
    let current = read_bytes(path)?;
    let damage = match current.as_deref().map(&parse) {
        Some(Ok(value)) => {
            return Ok(Loaded::Good {
                value,
                source: Source::Current,
                damage: None,
            });
        }
        Some(Err(error)) => Some(format!("{}: {error}", path.display())),
        None => None,
    };
    // A whole replacement is newer than the file and than its previous copy.
    if let Some(Ok(value)) = read_bytes(&sibling(path, UNFINISHED))?
        .as_deref()
        .map(&parse)
    {
        return Ok(Loaded::Good {
            value,
            source: Source::Unfinished,
            damage,
        });
    }
    let previous_path = sibling(path, PREVIOUS);
    let previous = read_bytes(&previous_path)?;
    Ok(match (damage, previous) {
        (None, None) => Loaded::Missing,
        (None, Some(bytes)) => Loaded::Damaged {
            reason: format!(
                "{} is missing, and its previous copy is still there",
                path.display()
            ),
            previous: parse(&bytes).ok(),
        },
        (Some(reason), previous) => Loaded::Damaged {
            reason,
            previous: previous.and_then(|bytes| parse(&bytes).ok()),
        },
    })
}

/// The previous copy of `path`, as [`replace`] keeps it.
pub(crate) fn previous_of(path: &Path) -> PathBuf {
    sibling(path, PREVIOUS)
}

/// Moves a file out of the way, to a `.damaged` sibling that does not exist yet (`.damaged`,
/// `.damaged.1`, ...), and returns where it went: nothing is written over, so nothing is lost
/// by it. `None` when the file does not exist.
///
/// # Errors
///
/// When the file exists and cannot be renamed.
pub(crate) fn set_aside(path: &Path) -> std::io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let first = sibling(path, DAMAGED);
    let mut to = first.clone();
    let mut number = 0;
    while to.exists() {
        number += 1;
        to = sibling(&first, &number.to_string());
    }
    match rename_over(path, &to) {
        Ok(()) => Ok(Some(to)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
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
        match load(path, text).unwrap() {
            Loaded::Good { value, source, .. } => (value, source),
            other => panic!("not readable: {other:?}"),
        }
    }

    #[test]
    fn a_replaced_file_holds_the_new_content_and_keeps_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        assert!(matches!(load(&path, text).unwrap(), Loaded::Missing));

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
    fn a_torn_file_is_damage_and_its_previous_copy_is_offered_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        replace(&path, b"one.", true).unwrap();
        replace(&path, b"two.", true).unwrap();
        // Cut short, as a write in place that a crash interrupted leaves it.
        std::fs::write(&path, "tw").unwrap();

        let Loaded::Damaged { reason, previous } = load(&path, text).unwrap() else {
            panic!("a torn file is damage");
        };
        assert!(
            reason.contains("s.messages.json") && reason.contains("torn"),
            "{reason}"
        );
        assert_eq!(previous.as_deref(), Some("one."));
        // Reading changed nothing.
        assert_eq!(std::fs::read(&path).unwrap(), b"tw");
        assert_eq!(std::fs::read(previous_of(&path)).unwrap(), b"one.");

        // Set aside, the damaged file no longer takes the good copy's place at the next write,
        // and a second damaged file does not take the first one's place either.
        let aside = set_aside(&path).unwrap().unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), b"tw");
        std::fs::write(&path, "thr").unwrap();
        let second = set_aside(&path).unwrap().unwrap();
        assert_ne!(aside, second);
        assert_eq!(std::fs::read(&aside).unwrap(), b"tw");
        assert_eq!(std::fs::read(&second).unwrap(), b"thr");
        assert_eq!(set_aside(&path).unwrap(), None);
        replace(&path, b"three.", true).unwrap();
        assert_eq!(std::fs::read(previous_of(&path)).unwrap(), b"one.");
        assert_eq!(read(&path), ("three.".into(), Source::Current));
    }

    #[test]
    fn a_file_with_no_good_copy_is_damaged_and_stays_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        std::fs::write(&path, "garbage").unwrap();
        let Loaded::Damaged { reason, previous } = load(&path, text).unwrap() else {
            panic!("no copy can be read");
        };
        assert!(reason.contains("torn"), "{reason}");
        assert_eq!(previous, None);
        assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // A damaged previous copy is not offered.
        std::fs::write(previous_of(&path), "also garbage").unwrap();
        assert!(matches!(
            load(&path, text).unwrap(),
            Loaded::Damaged { previous: None, .. }
        ));
        assert_eq!(std::fs::read(previous_of(&path)).unwrap(), b"also garbage");
    }

    /// A file that cannot be read at this moment is not a damaged file: the error comes back,
    /// and neither the file nor its previous copy is touched. (A directory in the file's place
    /// fails to read on every system, as a file another program holds does on Windows.)
    #[test]
    fn a_read_that_fails_is_an_error_not_damage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        replace(&path, b"one.", true).unwrap();
        replace(&path, b"two.", true).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();

        let error = load(&path, text).expect_err("the read fails");
        assert_ne!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(path.is_dir(), "nothing was renamed");
        assert_eq!(std::fs::read(previous_of(&path)).unwrap(), b"one.");
        let names = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(names, 2, "no file was set aside");
    }

    /// A first write that never finished leaves only a torn sibling: there is no file to be
    /// damaged, so the reader starts as if nothing had been written.
    #[test]
    fn a_torn_sibling_alone_is_a_file_that_was_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.messages.json");
        let [unfinished, _, _] = siblings(&path);
        std::fs::write(&unfinished, "on").unwrap();
        assert!(matches!(load(&path, text).unwrap(), Loaded::Missing));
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
