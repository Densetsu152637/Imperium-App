//! The file globs a server registers for `workspace/didChangeWatchedFiles`.

use std::path::Path;

use serde_json::Value;

const MAX_WATCHERS: usize = 256;

/// The absolute, `/`-separated patterns of a registration, or `None` when any of them leaves
/// `root`.
#[must_use]
pub fn patterns(root: &Path, watchers: &[Value]) -> Option<Vec<String>> {
    if watchers.len() > MAX_WATCHERS {
        return None;
    }
    let root_text = root.to_string_lossy().replace('\\', "/");
    let root_text = root_text.trim_end_matches('/');
    watchers
        .iter()
        .map(|watcher| {
            let glob = &watcher["globPattern"];
            let (base, pattern) = match glob {
                Value::String(pattern) => (None, pattern.as_str()),
                _ => {
                    let base = glob["baseUri"]
                        .as_str()
                        .or_else(|| glob["baseUri"]["uri"].as_str())?;
                    (Some(crate::from_uri(base)?), glob["pattern"].as_str()?)
                }
            };
            let pattern = pattern.replace('\\', "/");
            if pattern.len() > 1024 || pattern.split('/').any(|part| part == "..") {
                return None;
            }
            if let Some(base) = base {
                crate::inside(root, &base).then(|| {
                    let base = base.to_string_lossy().replace('\\', "/");
                    format!("{}/{pattern}", base.trim_end_matches('/'))
                })
            } else if pattern.starts_with('/') || pattern.as_bytes().get(1) == Some(&b':') {
                pattern
                    .strip_prefix(root_text)
                    .is_some_and(|rest| rest.starts_with('/'))
                    .then_some(pattern)
            } else {
                Some(format!("{root_text}/{pattern}"))
            }
        })
        .collect()
}

/// Whether `path` matches a pattern: `**` any folders, `*` and `?` within a name, `{a,b}`.
#[must_use]
pub fn matches(pattern: &str, path: &Path) -> bool {
    let path = path.to_string_lossy().replace('\\', "/");
    if let Some((head, rest)) = pattern.split_once('{')
        && let Some((choices, tail)) = rest.split_once('}')
    {
        return choices
            .split(',')
            .take(32)
            .any(|choice| matches(&format!("{head}{choice}{tail}"), Path::new(&path)));
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| segments(rest, &path[skip..])),
        Some((first, rest)) => path.split_first().is_some_and(|(name, tail)| {
            name_matches(first.as_bytes(), name.as_bytes()) && segments(rest, tail)
        }),
    }
}

fn name_matches(pattern: &[u8], name: &[u8]) -> bool {
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == name[n]) {
            (p, n) = (p + 1, n + 1);
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((at, from)) = star {
            (p, n) = (at + 1, from + 1);
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&byte| byte == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registration_outside_the_folder_is_refused() {
        let root = std::env::temp_dir();
        let outside = [serde_json::json!({"globPattern": "/etc/**"})];
        assert_eq!(patterns(&root, &outside), None);
        let inside = [serde_json::json!({"globPattern": "**/*.{rs,toml}"})];
        let found = patterns(&root, &inside).unwrap();
        assert!(matches(&found[0], &root.join("src").join("a.rs")));
        assert!(!matches(&found[0], &root.join("a.py")));
    }
}
