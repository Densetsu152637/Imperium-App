//! Spellings the screen cannot resolve from the text: shell variables, and Windows' short (8.3)
//! names and stream suffixes, which name a file by another name.

/// The variables a path may start with that the screen resolves (the home folder, the working
/// directory), lower-cased; anything after one must be a separator.
const KNOWN: &[&str] = &[
    "$home",
    "${home}",
    "$pwd",
    "${pwd}",
    "$env:userprofile",
    "$env:home",
    "%userprofile%",
    "%cd%",
];

/// Whether `raw` (a word as written) holds a variable the screen does not resolve: when `posix`
/// (a word of the POSIX reading) a `$` outside single quotes (`$TEMP`, `${X}`, `$(...)`, `$env:X`), and, where `cmd`
/// runs the line, a `%NAME%` (substrings such as `%CD:~0,3%` included) or a `!NAME!`. One known
/// variable at the start of the word, followed by a separator or nothing, is resolved.
pub(super) fn unknown_variable(raw: &str, posix: bool, cmd_runs: bool) -> bool {
    let mut spans = if posix {
        posix_variables(raw)
    } else {
        Vec::new()
    };
    if cmd_runs {
        spans.extend(cmd_variables(raw, '%'));
        spans.extend(cmd_variables(raw, '!'));
    }
    match spans.as_slice() {
        [] => false,
        [start] => !known_at(raw, *start),
        _ => true,
    }
}

/// Where a known variable starts the word (after an opening quote) and ends at a separator.
fn known_at(raw: &str, start: usize) -> bool {
    let opening = raw.len() - raw.trim_start_matches(['"', '\'']).len();
    if start != opening {
        return false;
    }
    let lower = raw[start..].to_ascii_lowercase();
    KNOWN.iter().any(|known| {
        lower
            .strip_prefix(known)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\', '"', '\'']))
    })
}

/// The byte offsets of the `$` expansions in `raw`, read as `sh` reads quotes and backslashes:
/// a single quote inside double quotes is literal, and `$'...'` (ANSI-C quoting, whose escapes
/// can spell any path) and `$"..."` count as expansions.
fn posix_variables(raw: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let (mut single, mut double) = (false, false);
    let mut chars = raw.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '\\' if !single => {
                chars.next();
            }
            '$' if !single => {
                let next = chars.peek().map(|(_, next)| *next);
                if next.is_some_and(|n| n.is_alphanumeric() || "_{(?#@*!$-'\"".contains(n)) {
                    found.push(at);
                }
            }
            _ => {}
        }
    }
    found
}

/// Whether `raw` holds a wildcard (`*`, `?`, `[`) the shell would expand: outside quotes and
/// backslash escapes in the POSIX reading, outside double quotes in `cmd`'s (where an MSYS
/// program expands its own arguments).
pub(super) fn unquoted_wildcard(raw: &str, posix: bool) -> bool {
    let (mut single, mut double) = (false, false);
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if posix && !double => single = !single,
            '"' if !single => double = !double,
            '\\' if posix && !single => {
                chars.next();
            }
            '*' | '?' | '[' if !single && !double => return true,
            _ => {}
        }
    }
    false
}

/// Whether `raw` (a word of the POSIX reading) holds an unquoted brace expansion (`{a,b}`,
/// `{1..3}`), which `bash` (also `sh` on macOS) expands into words the screen did not read.
/// Nested or not, any unquoted `{` that a later unquoted `}` closes with a `,` or `..` between
/// counts.
pub(super) fn brace_expansion(raw: &str) -> bool {
    let (mut single, mut double) = (false, false);
    let mut opens: Vec<String> = Vec::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '\\' if !single => {
                chars.next();
            }
            '{' if !single && !double => opens.push(String::new()),
            '}' if !single && !double => {
                if let Some(inside) = opens.pop() {
                    if inside.contains(',') || inside.contains("..") {
                        return true;
                    }
                    if let Some(outer) = opens.last_mut() {
                        outer.push_str(&inside);
                    }
                }
            }
            c if !single && !double => {
                if let Some(inside) = opens.last_mut() {
                    inside.push(c);
                }
            }
            _ => {}
        }
    }
    false
}

/// The byte offsets of `cmd` expansions delimited by `mark` (`%NAME%`, `!NAME!`): a pair with
/// at least one character between and no space; `%%` is a literal percent sign.
fn cmd_variables(raw: &str, mark: char) -> Vec<usize> {
    let mut found = Vec::new();
    let mut rest = raw
        .char_indices()
        .filter(|(_, c)| *c == mark)
        .map(|(at, _)| at);
    while let Some(open) = rest.next() {
        let Some(close) = rest.next() else {
            // A lone `%1` or `%~dp0` argument reference expands too.
            if mark == '%' && raw[open + 1..].starts_with(|c: char| c.is_ascii_digit() || c == '~')
            {
                found.push(open);
            }
            break;
        };
        let inside = &raw[open + 1..close];
        if !inside.is_empty() && !inside.contains(char::is_whitespace) {
            found.push(open);
        }
    }
    found
}

/// Whether `line` holds an unquoted escaped caret (`^^`), which one round of `cmd` turns into
/// a caret for the next round to read.
pub(super) fn nested_caret(line: &str) -> bool {
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '^' if !quoted && chars.next() == Some('^') => return true,
            _ => {}
        }
    }
    false
}

/// Whether a path names a file by an alias the screen cannot compare: an NTFS stream or index
/// suffix (`.git::$INDEX_ALLOCATION`, `x:$DATA`), or a short 8.3 name (`GIT~1\config`) in a
/// word that is plainly a path (it holds a separator, so a revision such as `HEAD~1` is not).
pub(super) fn alias_form(word: &str) -> bool {
    if word.contains(":$") {
        return true;
    }
    word.contains(['/', '\\']) && word.split(['/', '\\']).any(short_name)
}

/// A short 8.3 name: up to six characters, `~`, digits, and an extension of up to three.
fn short_name(part: &str) -> bool {
    let (base, extension) = part.rsplit_once('.').unwrap_or((part, ""));
    let Some((stem, number)) = base.split_once('~') else {
        return false;
    };
    (1..=6).contains(&stem.len())
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && extension.len() <= 3
}

/// What `normalise_path_for` does off Windows, written a second time over bytes. The P4 proof runs it
/// in place of the function, whose `format!` calls Kani cannot get through; the test here compares
/// the two on every path the proof covers, and `scripts/ci/kani-mutants.sh` runs it too.
#[cfg(any(kani, test))]
mod folding {
    pub(super) fn is_separator(byte: u8) -> bool {
        matches!(byte, b'/' | b'\\')
    }

    /// A folded path: at most two bytes for a drive, and one more than the path's own.
    pub(super) struct Folded {
        pub(super) bytes: [u8; 8],
        pub(super) length: usize,
    }

    impl Folded {
        fn push(&mut self, byte: u8) {
            self.bytes[self.length] = byte;
            self.length += 1;
        }
    }

    /// `normalise_path_for`'s reference off Windows, for a path without spaces: `/` between
    /// segments, `a:` spelt `/a`, and `.`, `..` and empty segments folded away.
    pub(super) fn folded(path: &[u8]) -> Folded {
        let mut out = Folded {
            bytes: [0; 8],
            length: 0,
        };
        let drive = path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':';
        if drive {
            out.push(b'/');
            out.push(path[0].to_ascii_lowercase());
        }
        let absolute = drive || (!path.is_empty() && is_separator(path[0]));
        let root = out.length;
        // Where each segment that `..` can remove starts, with the `/` before it.
        let mut names = [0_usize; 4];
        let mut depth = 0;
        let mut segment = root;
        let first = if drive { 2 } else { 0 };
        for at in first..=path.len() {
            let slash = absolute || segment > root;
            if at < path.len() && !is_separator(path[at]) {
                if slash && out.length == segment {
                    out.push(b'/');
                }
                out.push(path[at]);
                continue;
            }
            let start = if slash { segment + 1 } else { segment };
            let length = out.length.saturating_sub(start);
            if length == 1 && out.bytes[start] == b'.' {
                out.length = segment;
            } else if length == 2 && out.bytes[start] == b'.' && out.bytes[start + 1] == b'.' {
                if depth > 0 {
                    depth -= 1;
                    out.length = names[depth];
                } else if absolute {
                    out.length = segment;
                }
            } else if length > 0 {
                names[depth] = segment;
                depth += 1;
            }
            segment = out.length;
        }
        if absolute && out.length == root {
            out.push(b'/');
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::folded;
        use crate::rules::normalise_path_for;

        #[test]
        fn every_short_path_is_folded_as_the_reference_does() {
            let mut paths = vec![String::new()];
            let mut next = 0;
            while next < paths.len() {
                let path = paths[next].clone();
                next += 1;
                let reference = folded(path.as_bytes());
                assert_eq!(
                    normalise_path_for(&path, false).as_bytes(),
                    &reference.bytes[..reference.length],
                    "{path:?}"
                );
                let longer = ['/', '\\', '.', ':', 'a', 'b', '©'].map(|c| format!("{path}{c}"));
                paths.extend(longer.into_iter().filter(|path| path.len() <= 5));
            }
            assert!(paths.len() > 9_000, "{} paths", paths.len());
        }
    }
}

/// Kani proofs of this module's functions and of the folder check a path goes through.
///
/// Each harness covers every string of at most `N` bytes over the characters its function gives a
/// meaning to, one letter or digit, and `©` (two bytes, so a slice inside a character is caught).
/// Longer strings and other characters are left to the property tests. An unwinding bound that is
/// too low fails the harness, so no input within `N` is skipped silently.
///
/// Some functions are proven in two steps, because Kani runs out of time on both at once: a harness
/// shows that the inner function equals a reference (or returns what the next step assumes), and
/// the harness of the outer one runs that reference in its place. Three searches of the standard
/// library (`memchr`, `memrchr`, the vectorised substring search) are replaced by plain loops, and
/// some allocations by ones of a constant size, so they are trusted, not proven. Most harnesses also skip the standard library's UTF-8 check of
/// the generated text; the P1 and `short_name` harnesses keep it, and fail on text that is not.
///
/// Windows is excluded: Kani has no Windows build, so `kani.yml` runs on Linux only and the
/// Windows branches of path normalisation (`cfg!(windows)`) are not proven here.
///
/// `scripts/ci/kani-mutants.sh` runs them, checks that every `cover!` is reachable, and checks
/// that each harness fails on a mutant of the function it is about. A harness added here needs a
/// row in that script.
#[cfg(kani)]
mod proofs;
