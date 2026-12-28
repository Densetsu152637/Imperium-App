//! `permissions.accept_edits_commands`: the file commands `accept_edits` may run without asking.
//!
//! This reads far less than a shell does, so anything it does not fully understand asks: one
//! plain command (no expansion, quoting, glob, redirect or chain), a few harmless flags, and
//! paths that resolve strictly inside the working folders, with no hidden component (`.git`,
//! `.claude`, ...) and no symbolic link. Nothing recursive is in the set. It is off on Windows,
//! whose command shell reads the same text differently.

use std::path::{Component, Path, PathBuf};

use super::{
    CallKind, Permissions, RuleAction, Target, refused_write, resolved_form, safety_floor,
};

/// Each program with the flags it may carry, one letter each.
const PROGRAMS: [(&str, &str); 6] = [
    ("mkdir", "pv"),
    ("touch", ""),
    ("mv", "fnv"),
    ("cp", "fnpv"),
    ("rm", "fv"),
    ("rmdir", "v"),
];

/// The program and its path arguments, or `None` when the line is anything else.
fn parse(line: &str) -> Option<(&str, Vec<&str>)> {
    let line = line.trim();
    if line.contains(['\n', '\r']) {
        return None;
    }
    // `sed -i 's/from/to/g' file...`: only a plain substitution, which can neither run nor
    // write anything else.
    if let Some(rest) = line.strip_prefix("sed -i ") {
        let (script, files) = rest.strip_prefix('\'')?.split_once('\'')?;
        let mut parts = script.strip_prefix("s/")?.split('/');
        let (_, _, flags) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || script.contains('\\')
            || !flags.chars().all(|c| c == 'g' || c.is_ascii_digit())
            || !files.starts_with(' ')
        {
            return None;
        }
        return Some(("sed", paths(files.split_whitespace(), "")?));
    }
    let mut words = line.split_whitespace();
    let program = words.next()?;
    let (program, flags) = PROGRAMS.iter().find(|(name, _)| *name == program)?;
    Some((program, paths(words, flags)?))
}

/// The arguments that are paths. Flags come first and only from `flags`.
fn paths<'a>(words: impl Iterator<Item = &'a str>, flags: &str) -> Option<Vec<&'a str>> {
    let mut found = Vec::new();
    for word in words {
        if let Some(letters) = word.strip_prefix('-') {
            if !found.is_empty()
                || letters.is_empty()
                || !letters.chars().all(|c| flags.contains(c))
            {
                return None;
            }
        } else if word
            .chars()
            .all(|c| c.is_alphanumeric() || "_-./".contains(c))
        {
            found.push(word);
        } else {
            return None;
        }
    }
    (!found.is_empty()).then_some(found)
}

impl Permissions {
    /// Whether `line` is one of the file commands, touching only paths inside the working
    /// folders that no deny or ask rule, protected path or secret covers.
    pub(super) fn in_scope_file_command(&self, line: &str) -> bool {
        if cfg!(windows) || !self.folders.local {
            return false;
        }
        let (Some(dir), Some((program, args))) = (self.folders.run_dir.as_deref(), parse(line))
        else {
            return false;
        };
        let roots: Vec<PathBuf> = std::iter::once(dir.to_string())
            .chain(self.folders.scratch.clone())
            .chain(self.global_lists.directories())
            .filter(|root| Path::new(root).is_absolute())
            .filter_map(|root| resolved_form(Path::new(&root)))
            .collect();
        let fine = |path: &Path| self.in_scope(&roots, path);
        if !args.iter().all(|arg| fine(&Path::new(dir).join(arg))) {
            return false;
        }
        // Only files are moved or copied: a folder could carry protected files with it.
        if matches!(program, "mv" | "cp") {
            let Some((last, sources)) = args.split_last() else {
                return false;
            };
            let destination = Path::new(dir).join(last);
            return !sources.is_empty()
                && sources.iter().all(|source| {
                    let source = Path::new(dir).join(source);
                    source.is_file()
                        && source.file_name().is_some_and(|name| {
                            !destination.is_dir() || fine(&destination.join(name))
                        })
                });
        }
        true
    }

    fn in_scope(&self, roots: &[PathBuf], path: &Path) -> bool {
        if path.components().any(|part| part == Component::ParentDir)
            || std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return false;
        }
        let Some(real) = resolved_form(path) else {
            return false;
        };
        let inside = roots.iter().any(|root| {
            real.strip_prefix(root).is_ok_and(|rest| {
                !rest.as_os_str().is_empty()
                    && rest
                        .components()
                        .all(|part| !part.as_os_str().to_string_lossy().starts_with('.'))
            })
        });
        if !inside {
            return false;
        }
        // Both the spelling given and the resolved one must be free of rules.
        [path, real.as_path()].iter().all(|path| {
            let absolute = path.to_string_lossy().into_owned();
            let target = Target::Path {
                relative: None,
                absolute: absolute.clone(),
            };
            !refused_write(&absolute)
                && !safety_floor(CallKind::Edit, &target)
                && !self.secrecy.as_ref().is_some_and(|s| s.covers(&absolute))
                && ["read_file", "edit_file"].iter().all(|tool| {
                    !matches!(
                        self.evaluation(tool, &target).0,
                        Some(RuleAction::Deny | RuleAction::Ask)
                    )
                })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn only_plain_file_commands_are_read() {
        for line in [
            "mkdir -p a/b",
            "touch a.txt",
            "mv -n a b",
            "cp a b",
            "rm -f a",
            "rmdir a",
            "sed -i 's/a/b/g' f.txt",
        ] {
            assert!(parse(line).is_some(), "{line}");
        }
        for line in [
            "rm -rf a",
            "cp -r a b",
            "rmdir -p a/b",
            "rm $HOME",
            "rm ~/a",
            "rm *",
            "touch a; rm b",
            "touch a && rm b",
            "touch a > b",
            "touch 'a'",
            "rm `x`",
            "ls a",
            "rm",
            "touch a\nrm b",
            "sed -i 's/a/b/e' f",
            "sed -i 's/a/b/w x' f",
            "sed -i '1e id' f",
            "sed -i s/a/b/ f",
        ] {
            assert!(parse(line).is_none(), "{line}");
        }
    }
}
