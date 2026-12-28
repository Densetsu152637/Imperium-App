//! Approval of a hook's exact definition, without which its allow does nothing. The hash covers
//! the command line and the content of the program and of every argument that is a file, so an
//! edit voids the approval. Records are signed like repository trust records, with the same key.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::SecretStore;
use crate::repository_trust::{TrustError, hmac_hex, load_key, make_key, same_mac};

/// In `<data>`; one of the guarded approval records.
pub const APPROVALS_FILE: &str = "hook-approvals.json";

/// One approved definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookApproval {
    pub command: String,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    pub hash: String,
    mac: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ApprovalFile {
    #[serde(default)]
    records: Vec<HookApproval>,
}

/// The words of a shell command line; `None` when it holds anything a shell would act on, or a
/// quote is left open, so it can never allow.
fn words(line: &str) -> Option<Vec<String>> {
    // Home and wildcard expansion included: the file a shell would run must be the one covered.
    let special: &[char] = if cfg!(windows) {
        &[
            ';', '|', '&', '`', '$', '<', '>', '\n', '\r', '%', '^', '!', '~', '*', '?', '[', '{',
        ]
    } else {
        &[
            ';', '|', '&', '`', '$', '<', '>', '\n', '\r', '~', '*', '?', '[', '{', '\\',
        ]
    };
    if line.contains(special) {
        return None;
    }
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ' | '\t') => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    quote.is_none().then_some(out)
}

/// The file `program` starts: a path as named, or the first match on `PATH` (with `PATHEXT` on
/// Windows).
fn resolve_program(program: &str, cwd: &Path) -> Option<PathBuf> {
    let endings: Vec<String> = if cfg!(windows) {
        let known = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        std::iter::once(String::new())
            .chain(known.split(';').map(str::to_string))
            .collect()
    } else {
        vec![String::new()]
    };
    let folders: Vec<PathBuf> = if program.contains(['/', '\\']) {
        vec![cwd.to_path_buf()]
    } else {
        // `cmd` looks in the working folder first.
        let here = cfg!(windows).then(|| cwd.to_path_buf());
        let path = std::env::var_os("PATH").unwrap_or_default();
        here.into_iter()
            .chain(std::env::split_paths(&path))
            .collect()
    };
    folders.iter().find_map(|folder| {
        endings
            .iter()
            .map(|ending| folder.join(format!("{program}{ending}")))
            .find(|file| file.is_file())
    })
}

/// Script runners, build tools and wrappers: what they run is named in files nothing covers.
const RUNNERS: [&str; 45] = [
    "npm", "npx", "pnpm", "pnpx", "yarn", "bun", "bunx", "deno", "make", "gmake", "nmake", "cmake",
    "ninja", "just", "task", "cargo", "go", "gradle", "gradlew", "mvn", "mvnw", "rake", "bundle",
    "poetry", "uv", "uvx", "pipx", "pipenv", "nox", "tox", "dotnet", "composer", "env", "xargs",
    "timeout", "nohup", "nice", "ionice", "time", "sudo", "doas", "setsid", "stdbuf", "busybox",
    "watch",
];

/// A program's name without folder, case or a program ending.
fn stem(program: &str) -> String {
    let name = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending))
        .unwrap_or(&name)
        .to_string()
}

/// Whether `stem` runs a script it is given, so that the script is what must be covered.
fn interpreter(stem: &str) -> bool {
    let unversioned = stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    matches!(
        unversioned,
        "python"
            | "py"
            | "pythonw"
            | "pypy"
            | "node"
            | "nodejs"
            | "tsx"
            | "ts-node"
            | "ruby"
            | "perl"
            | "php"
            | "lua"
            | "java"
            | "rscript"
            | "julia"
    ) || shell(stem)
}

fn shell(stem: &str) -> bool {
    matches!(
        stem,
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "cmd" | "powershell" | "pwsh"
    )
}

/// Whether an interpreter's argument makes it run code other than a script file.
fn runs_inline(stem: &str, arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    if stem == "cmd" {
        return lower.starts_with("/c") || lower.starts_with("/k");
    }
    if matches!(stem, "powershell" | "pwsh") {
        // Any unambiguous start of `-Command` or `-EncodedCommand`.
        return lower.strip_prefix(['-', '/']).is_some_and(|flag| {
            !flag.is_empty()
                && ("command".starts_with(flag)
                    || "encodedcommand".starts_with(flag)
                    || flag == "ec")
        });
    }
    if matches!(arg, "--eval" | "--print") || arg.starts_with("--eval=") {
        return true;
    }
    let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.starts_with('-')) else {
        return false;
    };
    if shell(stem) {
        return cluster.contains('c');
    }
    // Python takes `-m` and `-c` anywhere in a run of flags (`-um`); `-W` and `-X` take the rest.
    let python = ["py", "python", "pythonw", "pypy"]
        .contains(&stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'));
    if python
        && cluster
            .split(['W', 'X'])
            .next()
            .is_some_and(|flags| flags.contains(['m', 'c']))
    {
        return true;
    }
    ["m", "c", "e", "p", "r"]
        .iter()
        .any(|flag| cluster.starts_with(flag))
}

/// The hash of a definition, and the files it covers (links resolved); `None` when it cannot be
/// pinned down.
pub fn definition(
    command: &str,
    args: Option<&[String]>,
    cwd: &Path,
) -> Option<(String, Vec<PathBuf>)> {
    let line: Vec<String> = match args {
        Some(args) => std::iter::once(command.to_string())
            .chain(args.iter().cloned())
            .collect(),
        None => words(command)?,
    };
    let (program, rest) = line.split_first()?;
    let name = stem(program);
    if RUNNERS.contains(&name.as_str()) {
        return None;
    }
    let mut files = vec![resolve_program(program, cwd)?];
    for word in rest {
        let value = word
            .split_once('=')
            .map_or(word.as_str(), |(_, value)| value);
        for candidate in [word.as_str(), value] {
            let file = cwd.join(candidate);
            if candidate.is_empty() {
                continue;
            }
            // What a folder holds is not covered.
            if file.is_dir() {
                return None;
            }
            if file.is_file() {
                files.push(file);
            }
        }
    }
    if interpreter(&name) {
        // Flags are the interpreter's own up to the script; after it they are the script's.
        let script = rest.iter().position(|word| cwd.join(word).is_file())?;
        if rest[..script].iter().any(|word| runs_inline(&name, word)) {
            return None;
        }
    }
    let mut hasher = Sha256::new();
    let mut feed = |bytes: &[u8]| {
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    feed(if args.is_some() {
        b"exec".as_slice()
    } else {
        b"shell".as_slice()
    });
    feed(command.as_bytes());
    for arg in args.unwrap_or_default() {
        feed(arg.as_bytes());
    }
    let mut real = Vec::new();
    for file in files {
        let file = std::fs::canonicalize(file).ok()?;
        feed(file.to_string_lossy().as_bytes());
        feed(&std::fs::read(&file).ok()?);
        real.push(file);
    }
    let hash = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some((hash, real))
}

fn read_file(data_dir: &Path) -> Result<ApprovalFile, TrustError> {
    match std::fs::read_to_string(data_dir.join(APPROVALS_FILE)) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ApprovalFile::default()),
        Err(error) => Err(error.into()),
    }
}

fn write_file(data_dir: &Path, file: &ApprovalFile) -> Result<(), TrustError> {
    std::fs::create_dir_all(data_dir)?;
    let scratch = data_dir.join(format!("{APPROVALS_FILE}.tmp"));
    std::fs::write(&scratch, serde_json::to_vec_pretty(file)?)?;
    std::fs::rename(scratch, data_dir.join(APPROVALS_FILE))?;
    Ok(())
}

/// Records the user's approval; `false` when the definition can never allow.
pub fn approve(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    command: &str,
    args: Option<&[String]>,
    cwd: &Path,
) -> Result<bool, TrustError> {
    let Some((hash, _)) = definition(command, args, cwd) else {
        return Ok(false);
    };
    let key = make_key(secrets)?;
    let mut file = read_file(data_dir)?;
    file.records.retain(|record| record.hash != hash);
    file.records.push(HookApproval {
        command: command.to_string(),
        args: args.map(<[String]>::to_vec),
        mac: hmac_hex(&key, &["hook", &hash]),
        hash,
    });
    write_file(data_dir, &file)?;
    Ok(true)
}

pub fn list(data_dir: &Path) -> Result<Vec<HookApproval>, TrustError> {
    Ok(read_file(data_dir)?.records)
}

/// Removes the approvals whose hash starts with `prefix`; how many.
pub fn revoke(data_dir: &Path, prefix: &str) -> Result<usize, TrustError> {
    let mut file = read_file(data_dir)?;
    let before = file.records.len();
    if !prefix.is_empty() {
        file.records
            .retain(|record| !record.hash.starts_with(prefix));
    }
    let removed = before - file.records.len();
    if removed > 0 {
        write_file(data_dir, &file)?;
    }
    Ok(removed)
}

/// Whether this definition is approved now and none of its files is under a folder of
/// `writable`, which an agent can change.
pub fn approved(
    data_dir: &Path,
    secrets: &dyn SecretStore,
    command: &str,
    args: Option<&[String]>,
    cwd: &Path,
    writable: &[PathBuf],
) -> bool {
    let Ok(file) = read_file(data_dir) else {
        return false;
    };
    if file.records.is_empty() {
        return false;
    }
    let Some((hash, files)) = definition(command, args, cwd) else {
        return false;
    };
    let inside = writable
        .iter()
        .filter_map(|folder| std::fs::canonicalize(folder).ok())
        .any(|folder| files.iter().any(|file| file.starts_with(&folder)));
    let Some(key) = load_key(secrets) else {
        return false;
    };
    !inside
        && file.records.iter().any(|record| {
            record.hash == hash && same_mac(&record.mac, &hmac_hex(&key, &["hook", &hash]))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemorySecrets;

    #[test]
    fn an_edit_or_a_writable_folder_voids_the_allow() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        // The long spelling: a temporary folder given by its short name (`RUNNER~1`) holds a `~`,
        // and a line with one is never approved.
        let real = std::fs::canonicalize(folder.path()).unwrap();
        let real = real.display().to_string();
        let here = Path::new(real.strip_prefix(r"\\?\").unwrap_or(&real));
        let script = here.join("check.cmd");
        std::fs::write(&script, "one").unwrap();
        let command = format!("'{}'", script.display());
        let secrets = MemorySecrets::default();
        let allows =
            |writable: &[PathBuf]| approved(data.path(), &secrets, &command, None, here, writable);
        assert!(!allows(&[]));
        assert!(approve(data.path(), &secrets, &command, None, here).unwrap());
        assert!(allows(&[]));
        assert!(!allows(&[here.to_path_buf()]));
        std::fs::write(&script, "two").unwrap();
        assert!(!allows(&[]));
        assert!(words("a; b").is_none() && words("a $(b)").is_none() && words("a \"b").is_none());
    }

    #[test]
    fn a_line_the_shell_would_expand_cannot_be_approved() {
        assert_eq!(words("python3 ~/x.py"), None);
        assert_eq!(words("sh *.sh"), None);
    }

    #[test]
    fn what_runs_uncovered_code_cannot_be_approved() {
        let folder = tempfile::tempdir().unwrap();
        let here = folder.path();
        std::fs::create_dir(here.join("tools")).unwrap();
        std::fs::write(here.join("check.py"), "").unwrap();
        for command in [
            "npm run guard",
            "make guard",
            "python -m guard",
            "python -c pass check.py",
            "node tools",
            "python",
            "timeout 10 npm run guard",
            "nohup python3 -m guard",
            "pypy3 -m guard",
            "python3 -um guard check.py",
        ] {
            assert!(definition(command, None, here).is_none(), "{command}");
        }
    }
}
