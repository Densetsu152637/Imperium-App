//! How file patterns match paths, in one place for every crate.
//!
//! There are two ways, chosen by what the pattern is for:
//!
//! - [`exact`]: for what permits or finds (allow rules, skills' file limits, the search tools). A
//!   name after `**/` is a whole file or folder name.
//! - [`wide`]: for what blocks or leaves out (deny and ask rules, the safety floor, sandbox copy
//!   exclusions). A name after `**/` also covers names that end with it. It matches everything
//!   [`exact`] does.
//!
//! | In the pattern | Matches |
//! | --- | --- |
//! | `?` | one character but `/` |
//! | `*` | any run of characters but `/`, also none |
//! | `**` | any run of characters, `/` included, also none |
//! | `**/name` | `name` at any depth, also the first segment; [`wide`] also `my-name` |
//! | `a/**/b` | `b` at any depth below `a`, also directly in it; [`wide`] also `a/my-b` |
//! | `a/**`, `a/**/` | everything below `a`; callers that also cover `a` itself add that |
//! | anything else | itself, a leading or trailing `/` included |
//!
//! Only `/` separates segments: callers turn Windows separators into `/` in both arguments first.
//! They also choose whether case counts (`fold` ignores it). The time taken is bounded by the
//! pattern's length times the path's.

/// `pattern` with `{a,b}` alternatives expanded into separate patterns, the first group first.
/// Groups do not nest, and from a `{` with no `}` after it the pattern stays as it is.
#[must_use]
pub fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_string()];
    };
    let Some(close) = pattern[open..].find('}').map(|at| open + at) else {
        return vec![pattern.to_string()];
    };
    let (head, tail) = (&pattern[..open], &pattern[close + 1..]);
    pattern[open + 1..close]
        .split(',')
        .flat_map(|choice| expand_braces(&format!("{head}{choice}{tail}")))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Exact,
    Wide,
}

/// Whether `pattern` matches `text`, with a name after `**/` taken as a whole segment. For what
/// permits or finds.
#[must_use]
pub fn exact(pattern: &str, text: &str, fold: bool) -> bool {
    matches(pattern, text, fold, Reach::Exact)
}

/// Whether `pattern` matches `text`, with a name after `**/` also covering names that end with
/// it. For what blocks or leaves out.
#[must_use]
pub fn wide(pattern: &str, text: &str, fold: bool) -> bool {
    matches(pattern, text, fold, Reach::Wide)
}

fn matches(pattern: &str, text: &str, fold: bool, reach: Reach) -> bool {
    let normalize = |s: &str| -> Vec<char> {
        if fold {
            s.chars().flat_map(char::to_lowercase).collect()
        } else {
            s.chars().collect()
        }
    };
    let pattern = normalize(pattern);
    let text = normalize(text);
    // matches[i][j]: pattern[i..] matches text[j..].
    let (p, t) = (pattern.len(), text.len());
    let mut matches = vec![vec![false; t + 1]; p + 1];
    matches[p][t] = true;
    for i in (0..p).rev() {
        let double = pattern[i] == '*' && pattern.get(i + 1) == Some(&'*');
        for j in (0..=t).rev() {
            matches[i][j] = match pattern[i] {
                '*' if double => {
                    // `**` matches any run. With a following `/` (so `a/**/b` matches `a/b`) it
                    // ends where a segment starts, or anywhere when the pattern ends there or
                    // matches widely.
                    let after = i + 2;
                    let past_slash = pattern.get(after) == Some(&'/')
                        && (reach == Reach::Wide || after + 1 == p || j == 0 || text[j - 1] == '/');
                    matches[after][j]
                        || (past_slash && matches[after + 1][j])
                        || (j < t && matches[i][j + 1])
                }
                '*' => {
                    // The second star of a `**` is handled by the first.
                    if i > 0 && pattern[i - 1] == '*' {
                        matches[i + 1][j]
                    } else {
                        matches[i + 1][j] || (j < t && text[j] != '/' && matches[i][j + 1])
                    }
                }
                '?' => j < t && text[j] != '/' && matches[i + 1][j + 1],
                c => j < t && text[j] == c && matches[i + 1][j + 1],
            };
        }
    }
    matches[0][0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_whole_segments_after_a_double_star() {
        // Pattern, the paths it matches, the paths it does not.
        let table: &[(&str, &[&str], &[&str])] = &[
            (
                "**/test.mjs",
                &["test.mjs", "a/test.mjs", "a/b/test.mjs", "/test.mjs"],
                &["check.test.mjs", "a/check.test.mjs", "a/test.mjs/b"],
            ),
            (
                "**/*.test.mjs",
                &["check.test.mjs", "a/check.test.mjs"],
                &["test.mjs", "a/test.mjs"],
            ),
            (
                "**/*test.mjs",
                &["test.mjs", "check.test.mjs", "a/check.test.mjs"],
                &["a/test.mjs.txt"],
            ),
            (
                "a/**/b",
                &["a/b", "a/x/b", "a/x/y/b"],
                &["a/xb", "a/x/yb", "ab", "xa/b"],
            ),
            (
                "**/src/**",
                &["src/a", "x/src/a", "x/src/y/a"],
                &["my-src/a", "x/my-src/a", "src", "x/src-old/a"],
            ),
            ("a**/b", &["a/b", "ax/b", "a/x/b"], &["ab", "axb", "a/xb"]),
            ("**/**/b", &["b", "x/b", "x/y/b"], &["xb", "x/yb"]),
            ("**/?.rs", &["a.rs", "x/a.rs"], &["ab.rs", "x/ab.rs"]),
            ("**", &["a", "a/b", "/a", ""], &[]),
            ("a/**", &["a/b", "a/b/c", "a/"], &["a", "ab/c", "x/a/b"]),
            ("a/**/", &["a/b", "a/b/c", "a/"], &["a", "ab/c", "x/a/b"]),
            ("**/a/", &["a/", "x/a/"], &["a", "xa/", "a/b"]),
            ("/a/**/b", &["/a/b", "/a/x/b"], &["a/b", "/a/xb"]),
            ("C:/**/b", &["C:/b", "C:/x/b"], &["C:/xb", "D:/b"]),
            // Only `/` is a separator; the callers convert Windows paths.
            ("**/b", &["b"], &["a\\b"]),
        ];
        for (pattern, hits, misses) in table {
            for path in *hits {
                assert!(exact(pattern, path, false), "{pattern} matches {path}");
                assert!(wide(pattern, path, false), "{pattern} covers {path}");
            }
            for path in *misses {
                assert!(!exact(pattern, path, false), "{pattern} leaves {path}");
            }
        }
        assert!(exact("**/Test.MJS", "A/test.mjs", true));
        assert!(!exact("**/Test.MJS", "A/test.mjs", false));
        assert!(!exact("**/Test.MJS", "A/check.test.mjs", true));
    }

    #[test]
    fn wide_matching_also_covers_names_that_end_with_the_name() {
        for (pattern, path) in [
            ("**/.env", "prod.env"),
            ("**/.env", "a/prod.env"),
            ("a/**/b", "a/x/my-b"),
            ("**/src/**", "x/my-src/a"),
        ] {
            assert!(wide(pattern, path, false), "{pattern} covers {path}");
            assert!(!exact(pattern, path, false), "{pattern} is not {path}");
        }
        assert!(!wide("a/*/b", "a/x/my-b", false));
        assert!(!wide("*.rs", "src/main.rs", false));
    }

    #[test]
    fn many_double_stars_take_bounded_time() {
        let pattern = "**/".repeat(60) + "x";
        let path = "a/".repeat(200) + "y";
        assert!(!exact(&pattern, &path, false));
        assert!(!wide(&pattern, &path, false));
    }

    #[test]
    fn braces_expand_into_alternatives_in_order() {
        assert_eq!(expand_braces("*.{ts,tsx}"), ["*.ts", "*.tsx"]);
        assert_eq!(expand_braces("{a,b}/{c,d}"), ["a/c", "a/d", "b/c", "b/d"]);
        assert_eq!(expand_braces("src/*.{rs,toml}"), ["src/*.rs", "src/*.toml"]);
        assert_eq!(expand_braces("plain"), ["plain"]);
        assert_eq!(expand_braces("a{b"), ["a{b"]);
        assert_eq!(expand_braces("a}{b"), ["a}{b"]);
        assert_eq!(expand_braces("x{,y}"), ["x", "xy"]);
        // Not nested: the first `}` closes the group.
        assert_eq!(expand_braces("{a,{b,c}}"), ["a}", "b", "c}"]);
    }
}
