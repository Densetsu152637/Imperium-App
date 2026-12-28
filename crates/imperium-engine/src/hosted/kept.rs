//! Finding kept memory by its words: the last check on what a hosted model is sent. It is a net
//! under the marks and the records of which call read a memory, not their replacement: it knows
//! only text that is still word for word, however it was escaped, quoted, wrapped or spaced.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use imperium_memory::Entry;

/// The words of kept memory that in a row are taken for it.
const WINDOW: usize = 8;
/// A shorter line or entry counts whole, when it has this many words and letters...
const MIN_WORDS: usize = 3;
const MIN_CHARS: usize = 20;
/// ...or this many letters in fewer words, as a key or an address has.
const MIN_CHARS_ALONE: usize = 32;

/// One word of a text: letters and digits in lower case.
struct Word {
    hash: u64,
    chars: usize,
    span: Range<usize>,
}

const SEED: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0000_0100_0000_01b3;

fn mixed(hash: u64, value: u64) -> u64 {
    (hash.rotate_left(5) ^ value).wrapping_mul(PRIME)
}

fn run_hash(words: &[Word]) -> u64 {
    words
        .iter()
        .fold(mixed(SEED, words.len() as u64), |hash, word| {
            mixed(hash, word.hash)
        })
}

/// What stands at the start of `rest` for one character: the character (`None` for something
/// that only parts words) and its length. `rest` starts with a backslash or an ampersand.
fn escape(rest: &str) -> (Option<char>, usize) {
    if let Some(entity) = rest.strip_prefix('&') {
        let Some(end) = entity.bytes().take(9).position(|byte| byte == b';') else {
            return (None, 1);
        };
        let name = &entity[..end];
        let code = match name.strip_prefix('#') {
            Some(number) => match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => number.parse().ok(),
            },
            None if ["lt", "gt", "amp", "quot", "apos", "nbsp"].contains(&name) => {
                return (None, end + 2);
            }
            None => None,
        };
        return match code.and_then(char::from_u32) {
            Some(c) => (Some(c), end + 2),
            None => (None, 1),
        };
    }
    let slashes = rest.bytes().take_while(|byte| *byte == b'\\').count();
    // An even number stands for backslashes; an odd one escapes what follows.
    if slashes % 2 == 0 {
        return (None, slashes);
    }
    let after = &rest[slashes..];
    match after.as_bytes().first() {
        Some(b'n' | b'r' | b't' | b'b' | b'f') => (None, slashes + 1),
        Some(b'u') => {
            let code = after
                .get(1..5)
                .and_then(|hex| u32::from_str_radix(hex, 16).ok());
            match code {
                Some(code) => (char::from_u32(code), slashes + 5),
                None => (None, slashes),
            }
        }
        _ => (None, slashes),
    }
}

fn words(text: &str) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut open: Option<Word> = None;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let (c, len) = match c {
            '\\' | '&' => escape(&text[at..]),
            c => (Some(c), c.len_utf8()),
        };
        let end = at + len;
        match c {
            Some(c) if c.is_alphanumeric() => {
                let word = open.get_or_insert(Word {
                    hash: SEED,
                    chars: 0,
                    span: at..at,
                });
                for lower in c.to_lowercase() {
                    word.hash = (word.hash ^ u64::from(u32::from(lower))).wrapping_mul(PRIME);
                }
                word.chars += 1;
                word.span.end = end;
            }
            // Nothing a reader sees: the word goes on.
            Some('\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}') => {}
            _ => words.extend(open.take()),
        }
        at = end;
    }
    words.extend(open);
    words
}

/// `text` as it is, and as it stands inside a JSON string, also one in another.
fn forms(text: &str) -> [String; 3] {
    let quoted = |text: &str| serde_json::Value::from(text).to_string();
    let once = quoted(text);
    let twice = quoted(&once);
    [text.to_owned(), once, twice]
}

/// What is looked for: runs of words of the entries the user keeps on this computer.
#[derive(Debug, Default)]
pub(super) struct Index {
    /// The hashes of the runs of each length, with the entry each is from.
    runs: [HashMap<u64, usize>; WINDOW + 1],
    /// The entries' names.
    names: Vec<String>,
}

/// A piece of kept memory in a text.
#[derive(Debug)]
pub(super) struct Found {
    pub(super) span: Range<usize>,
    /// The entries it is from.
    entries: BTreeSet<usize>,
}

impl Index {
    pub(super) fn of<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Index {
        let mut index = Index::default();
        for entry in entries {
            index.names.push(entry.name.clone());
            for text in [&entry.description, &entry.body] {
                for form in forms(text) {
                    index.add(&words(&form));
                }
                for line in text.lines() {
                    index.add(&words(line));
                }
            }
        }
        index
    }

    /// The names of the entries `found` is from.
    pub(super) fn names<'a>(&'a self, found: &'a Found) -> impl Iterator<Item = &'a str> {
        found
            .entries
            .iter()
            .map(|entry| self.names[*entry].as_str())
    }

    fn add(&mut self, words: &[Word]) {
        let entry = self.names.len() - 1;
        let chars = |run: &[Word]| run.iter().map(|word| word.chars).sum::<usize>();
        if words.len() >= WINDOW {
            for run in words.windows(WINDOW) {
                if chars(run) >= MIN_CHARS {
                    self.runs[WINDOW].entry(run_hash(run)).or_insert(entry);
                }
            }
        } else {
            let chars = chars(words);
            if (words.len() >= MIN_WORDS && chars >= MIN_CHARS) || chars >= MIN_CHARS_ALONE {
                self.runs[words.len()]
                    .entry(run_hash(words))
                    .or_insert(entry);
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.runs.iter().all(HashMap::is_empty)
    }

    /// Where `text` holds kept memory, in order and apart from each other. A run that `typed` holds is the user's own words and is not reported.
    pub(super) fn find(&self, text: &str, typed: &Typed) -> Vec<Found> {
        if self.is_empty() {
            return Vec::new();
        }
        let words = words(text);
        let mut found: Vec<Found> = Vec::new();
        for from in 0..words.len() {
            for (length, runs) in self.runs.iter().enumerate() {
                if runs.is_empty() || from + length > words.len() {
                    continue;
                }
                let hash = run_hash(&words[from..from + length]);
                let Some(entry) = runs.get(&hash).filter(|_| !typed.holds(hash)) else {
                    continue;
                };
                let to = from + length;
                match found.last_mut() {
                    Some(last) if from <= last.span.end => {
                        last.span.end = last.span.end.max(to);
                        last.entries.insert(*entry);
                    }
                    _ => found.push(Found {
                        span: from..to,
                        entries: BTreeSet::from([*entry]),
                    }),
                }
            }
        }
        for Found { span, .. } in &mut found {
            *span = words[span.start].span.start..words[span.end - 1].span.end;
        }
        found
    }
}

/// What the user typed into the session's messages.
#[derive(Debug, Default)]
pub(super) struct Typed {
    texts: Vec<String>,
    runs: std::cell::OnceCell<HashSet<u64>>,
}

impl Typed {
    pub(super) fn of(texts: Vec<String>) -> Typed {
        Typed {
            texts,
            runs: std::cell::OnceCell::new(),
        }
    }

    /// Read only once something was found, which is seldom.
    fn holds(&self, hash: u64) -> bool {
        self.runs
            .get_or_init(|| {
                self.texts
                    .iter()
                    .flat_map(|text| forms(text))
                    .flat_map(|form| {
                        let words = words(&form);
                        (1..=WINDOW)
                            .flat_map(|length| {
                                words.windows(length).map(run_hash).collect::<Vec<_>>()
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect()
            })
            .contains(&hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "The staging host is db7.example.net, behind <vpn>.\n\
                         Path C:\\new\\tools holds the \"release\" keys for Ravenna.\n\
                         Ask Imke.";

    fn index() -> Index {
        let entries = imperium_memory::environment::entries(&format!("## hosts\n\n{ENTRY}\n"));
        assert_eq!(entries[0].body.trim(), ENTRY);
        Index::of(&entries)
    }

    fn found(text: &str) -> usize {
        index().find(text, &Typed::default()).len()
    }

    #[test]
    fn an_entry_is_found_however_it_is_escaped_quoted_or_spaced() {
        let json = serde_json::to_string(ENTRY).unwrap();
        let twice = serde_json::to_string(&json).unwrap();
        for text in [
            ENTRY.to_owned(),
            ENTRY.to_uppercase(),
            ENTRY.replace('<', "\u{2039}").replace('[', "("),
            ENTRY.replace('<', "&lt;").replace('"', "&quot;"),
            ENTRY.replace('\n', "\n> "),
            ENTRY.split_whitespace().collect::<Vec<_>>().join("  \n"),
            json.replace('<', "\\u003c"),
            json,
            twice,
        ] {
            let index = index();
            let wrapped = format!("before {text} after");
            let found = index.find(&wrapped, &Typed::default());
            assert_eq!(found.len(), 1, "{wrapped}");
            let mut left = wrapped.clone();
            left.replace_range(found[0].span.clone(), "");
            assert_eq!(index.names(&found[0]).collect::<Vec<_>>(), ["hosts"]);
            assert!(left.starts_with("before "), "{left}");
            assert!(left.ends_with(" after"), "{left}");
            for word in ["staging", "db7", "Ravenna", "Imke"] {
                assert!(
                    !left.to_lowercase().contains(&word.to_lowercase()),
                    "{left}"
                );
            }
        }
    }

    #[test]
    fn a_part_of_an_entry_is_found_and_common_words_are_not() {
        assert_eq!(
            found("x holds the \"release\" keys for Ravenna. Ask Imke y"),
            1
        );
        // With line numbers between the lines, each line is still found.
        let numbered: String = ENTRY
            .lines()
            .enumerate()
            .map(|(n, line)| format!("{:>6}\t{line}\n", n + 1))
            .collect();
        assert_eq!(found(&numbered), 2);
        assert_eq!(found("Ask Imke."), 0, "too short to mean the entry");
        assert_eq!(found("The staging host is up."), 0);
    }

    #[test]
    fn what_the_user_typed_is_theirs() {
        let index = index();
        let typed = Typed::of(vec![format!("please note: {ENTRY}")]);
        assert!(index.find(ENTRY, &typed).is_empty());
        let typed = Typed::of(vec!["please note the staging host".into()]);
        assert_eq!(index.find(ENTRY, &typed).len(), 1);
    }

    #[test]
    fn broken_escapes_end_the_reading_nowhere_odd() {
        for text in [
            "\\",
            "\\u12",
            "\\ud800x",
            "&#x110000;",
            "&",
            "&é;",
            "\\ué",
            "a\\",
        ] {
            words(text);
        }
    }
}
