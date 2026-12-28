//! Pinned evaluation suites: the file format, sealed storage and import
//! (docs/03-agent-engine.md#pinned-evaluation-suites).
//!
//! Importing is the user's act. The whole file is kept sealed under the user's Ratio key, so a
//! plain search of the data folder finds no case text, and its SHA-256 pins are written to the
//! user's own configuration (`eval.suites`), which no project file or agent can set.

use std::path::{Path, PathBuf};

use imperium_config::{Paths, SecretStore, open_sealed, seal, write_sealed_file};
use imperium_protocol::methods::HarnessSuite;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The largest suite file read.
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_CASES: usize = 1000;

/// Which side of the split a case is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Split {
    Visible,
    HeldOut,
}

/// How a case's answer is graded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grader {
    Exact,
    Contains,
}

/// One case of a suite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    pub text: String,
    pub split: Split,
    pub grader: Grader,
    pub expect: String,
    /// The task writes files: it is run only in a throwaway sandbox.
    #[serde(default)]
    pub write: bool,
}

/// A parsed suite file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    pub package: String,
    pub entry: String,
    /// An LLM judge, used only when the suite names its model.
    #[serde(default)]
    pub judge: Option<String>,
    /// Whether held-out text may be sent to a hosted model.
    #[serde(default)]
    pub hosted: bool,
    #[serde(rename = "case")]
    pub cases: Vec<Case>,
}

impl Suite {
    /// Parses a suite file.
    ///
    /// # Errors
    ///
    /// What is wrong and, where it is known, on which line. No case text is quoted.
    pub fn parse(text: &str) -> Result<Self, String> {
        let suite: Self = toml::from_str(text).map_err(|error| {
            let line = error.span().map_or(1, |span| {
                text.get(..span.start)
                    .map_or(1, |head| head.matches('\n').count() + 1)
            });
            format!("line {line}: {}", error.message())
        })?;
        let line_of = |index: usize| {
            text.lines()
                .enumerate()
                .filter(|(_, line)| line.trim() == "[[case]]")
                .nth(index)
                .map_or(1, |(n, _)| n + 1)
        };
        if suite.package.trim().is_empty() || suite.entry.trim().is_empty() {
            return Err("line 1: package and entry must not be empty".into());
        }
        if suite.cases.is_empty() || suite.cases.len() > MAX_CASES {
            return Err(format!("line 1: a suite holds 1 to {MAX_CASES} cases"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for (index, case) in suite.cases.iter().enumerate() {
            if case.id.is_empty() || case.id.chars().any(char::is_control) || !seen.insert(&case.id)
            {
                return Err(format!(
                    "line {}: a case id is empty or used twice",
                    line_of(index)
                ));
            }
            if case.expect.is_empty() {
                return Err(format!("line {}: expect is empty", line_of(index)));
            }
        }
        Ok(suite)
    }

    /// The number of cases on `split`.
    #[must_use]
    pub fn count(&self, split: Split) -> u64 {
        self.cases.iter().filter(|c| c.split == split).count() as u64
    }

    /// The pin of the split: which case is on which side.
    #[must_use]
    pub fn split_sha256(&self) -> String {
        let mut lines: Vec<String> = self
            .cases
            .iter()
            .map(|c| format!("{}\t{:?}\n", c.id, c.split))
            .collect();
        lines.sort();
        sha256(lines.concat().as_bytes())
    }
}

/// The SHA-256 of `bytes`, in hex.
pub(crate) fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// What is sealed for one package.
#[derive(Serialize, Deserialize)]
struct Stored {
    source: String,
    text: String,
}

fn folder(paths: &Paths) -> PathBuf {
    // Inside the candidates folder, which the safety floor guards already.
    paths
        .data_dir()
        .join(crate::state::protect::HARNESS_CANDIDATES_DIR)
        .join("suites")
}

fn file(paths: &Paths, package: &str) -> PathBuf {
    folder(paths).join(format!("{}.sealed", sha256(package.as_bytes())))
}

fn context(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    format!("imperium eval suite {name}")
}

/// The user's Ratio key; refusing when there is no keychain to keep it.
fn key(secrets: &dyn SecretStore) -> Result<[u8; 32], String> {
    crate::ratio_state::sealing_key(secrets)
        .ok_or_else(|| "the keychain is not available, so the suite is not stored".into())
}

fn pins(paths: &Paths) -> Result<std::collections::BTreeMap<String, Pins>, String> {
    let settings = imperium_config::load(paths, None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| error.to_string())?;
    Ok(settings.eval.suites)
}

type Pins = imperium_config::EvalSuitePins;

fn view(suite: &Suite, source: String, pins: &Pins) -> HarnessSuite {
    HarnessSuite {
        package: suite.package.clone(),
        source,
        suite_sha256: pins.suite_sha256.clone(),
        split_sha256: pins.split_sha256.clone(),
        canary_sha256: pins.canary_sha256.clone(),
        visible_cases: suite.count(Split::Visible),
        held_out_cases: suite.count(Split::HeldOut),
    }
}

/// Imports the suite file at `source`: seals it and pins it. The source file is left in place
/// and still holds the held-out text.
///
/// # Errors
///
/// A file that cannot be read or is malformed; a package already pinned to different content;
/// no keychain; a configuration that cannot be written.
pub fn import(
    paths: &Paths,
    secrets: &dyn SecretStore,
    source: &Path,
) -> Result<HarnessSuite, String> {
    let shown = source.display().to_string();
    if !source.is_absolute() {
        return Err("give the suite file by its absolute path".into());
    }
    let size = std::fs::metadata(source)
        .map_err(|e| format!("cannot read {shown}: {e}"))?
        .len();
    if size > MAX_BYTES {
        return Err(format!("{shown} is larger than {MAX_BYTES} bytes"));
    }
    let text = std::fs::read_to_string(source).map_err(|e| format!("cannot read {shown}: {e}"))?;
    let suite = Suite::parse(&text).map_err(|e| format!("{shown}: {e}"))?;
    let new = Pins {
        suite_sha256: sha256(text.as_bytes()),
        split_sha256: suite.split_sha256(),
        canary_sha256: imperium_engine::ratio::builtin_canary_pin(),
    };
    if pins(paths)?
        .get(&suite.package)
        .is_some_and(|old| *old != new)
    {
        return Err(format!(
            "{shown} differs from the suite pinned for {}: remove [eval.suites] for it in your \
             configuration to replace it",
            suite.package
        ));
    }
    let key = key(secrets)?;
    let stored = serde_json::to_string(&Stored {
        source: shown.clone(),
        text,
    })
    .map_err(|e| e.to_string())?;
    let path = file(paths, &suite.package);
    let sealed = seal(&key, &context(&path), stored.as_bytes()).map_err(|e| e.to_string())?;
    write_sealed_file(&path, &sealed).map_err(|e| e.to_string())?;
    imperium_config::set_eval_suite_pins(paths, &suite.package, &new, std::env::vars())
        .map_err(|e| e.to_string())?;
    Ok(view(&suite, shown, &new))
}

/// The pinned suite of `package`, opened in this process only.
///
/// # Errors
///
/// No pin, a missing or unopenable file, or a file that does not match its pins.
pub fn load(
    paths: &Paths,
    secrets: &dyn SecretStore,
    package: &str,
) -> Result<(Suite, HarnessSuite), String> {
    let pinned = pins(paths)?
        .remove(package)
        .ok_or_else(|| format!("no suite is pinned for {package}"))?;
    let path = file(paths, package);
    let sealed =
        std::fs::read_to_string(&path).map_err(|_| format!("the suite of {package} is missing"))?;
    let changed = || format!("the suite of {package} does not match its pin: import it again");
    let plain = open_sealed(&key(secrets)?, &context(&path), &sealed).ok_or_else(changed)?;
    let stored: Stored = serde_json::from_slice(&plain).map_err(|_| changed())?;
    let suite = Suite::parse(&stored.text).map_err(|_| changed())?;
    if suite.package != package
        || sha256(stored.text.as_bytes()) != pinned.suite_sha256
        || suite.split_sha256() != pinned.split_sha256
        || imperium_engine::ratio::builtin_canary_pin() != pinned.canary_sha256
    {
        return Err(changed());
    }
    let shown = view(&suite, stored.source, &pinned);
    Ok((suite, shown))
}

/// The pinned suites that still match their pins.
///
/// # Errors
///
/// When the configuration cannot be read.
pub fn list(paths: &Paths, secrets: &dyn SecretStore) -> Result<Vec<HarnessSuite>, String> {
    Ok(pins(paths)?
        .keys()
        .filter_map(|package| load(paths, secrets, package).ok().map(|(_, view)| view))
        .collect())
}

#[cfg(test)]
mod tests {
    use imperium_config::{MemorySecrets, UnavailableSecrets};

    use super::*;

    const SUITE: &str = r#"package = "user:consul"
entry = "main"

[[case]]
id = "a"
text = "visible question"
split = "visible"
grader = "exact"
expect = "4"

[[case]]
id = "b"
text = "secret held out question"
split = "held_out"
grader = "contains"
expect = "Paris"
"#;

    fn holds(dir: &Path, needle: &[u8]) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                holds(&path, needle)
            } else {
                std::fs::read(path)
                    .unwrap()
                    .windows(needle.len())
                    .any(|w| w == needle)
            }
        })
    }

    #[test]
    fn a_malformed_suite_is_refused_with_its_line() {
        let error = Suite::parse(&SUITE.replace("\"contains\"", "\"regex\"")).unwrap_err();
        assert!(error.starts_with("line 15:"), "{error}");
        let error = Suite::parse(&SUITE.replace("id = \"b\"", "id = \"a\"")).unwrap_err();
        assert!(error.starts_with("line 11:"), "{error}");
    }

    #[test]
    fn an_import_seals_the_text_pins_it_and_refuses_a_changed_file() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let paths = Paths::in_one_folder(home.path());
        let source = elsewhere.path().join("s.toml");
        std::fs::write(&source, SUITE).unwrap();
        let secrets = MemorySecrets::new();
        let shown = import(&paths, &secrets, &source).unwrap();
        assert_eq!((shown.visible_cases, shown.held_out_cases), (1, 1));
        assert_eq!(shown.source, source.display().to_string());
        assert!(!holds(home.path(), b"secret held out question"));
        assert!(source.exists());
        assert_eq!(
            load(&paths, &secrets, "user:consul").unwrap().0.cases.len(),
            2
        );
        std::fs::write(&source, SUITE.replace("Paris", "Rome")).unwrap();
        assert!(import(&paths, &secrets, &source).is_err());
    }

    #[test]
    fn no_keychain_refuses_the_import_and_writes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::in_one_folder(home.path());
        let source = home.path().join("s.toml");
        std::fs::write(&source, SUITE).unwrap();
        assert!(import(&paths, &UnavailableSecrets, &source).is_err());
        assert!(!folder(&paths).exists());
    }

    #[test]
    fn the_shipped_aedile_suite_loads_with_its_split_and_graders() {
        let suite = Suite::parse(include_str!("../../../../harnesses/aedile/suite.toml")).unwrap();
        assert_eq!(suite.package, "user:aedile");
        assert!(suite.cases.len() >= 20);
        for prefix in ["code-", "gen-"] {
            for split in [Split::Visible, Split::HeldOut] {
                let found = suite
                    .cases
                    .iter()
                    .filter(|case| case.id.starts_with(prefix) && case.split == split)
                    .count();
                assert!(found >= 4, "{prefix} {split:?}: {found}");
            }
        }
        assert!(suite.cases.iter().all(|case| !case.write));
    }
}
