//! The swarm trigger: does a message a person typed ask for a workflow run, and how big?
//!
//! The words come from a pack's `orchestrations/triggers.json`. Code, quoted text and `>` lines
//! are dropped first. A negated phrase does nothing; a phrase that does not plainly start an
//! order is borderline, and the caller asks before anything runs.

use std::collections::BTreeMap;

use serde::Deserialize;

/// Where a pack keeps its trigger words.
pub const TRIGGERS_PATH: &str = "orchestrations/triggers.json";

const NEGATIONS: [&str; 6] = ["don't", "dont", "not", "no", "stop", "never"];
/// Words that may come before an order without changing that it is one.
const FILLERS: [&str; 16] = [
    "go", "please", "then", "now", "just", "and", "so", "ok", "okay", "hey", "let's", "lets",
    "can", "could", "you", "yes",
];
/// After a phrase anywhere, these make it an order.
const FOLLOWERS: [&str; 5] = ["this", "it", "the", "on", "at"];
/// After a phrase that starts its clause, these also do.
const OPENERS: [&str; 7] = ["that", "these", "those", "all", "my", "our", "everything"];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    tiers: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    intensifiers: Vec<String>,
    #[serde(default)]
    diminishers: Vec<String>,
    #[serde(default)]
    bare_intensifiers: Vec<String>,
    #[serde(default)]
    bare_intensifier_tier: Option<u8>,
}

/// A pack's trigger words.
#[derive(Debug, Clone)]
pub struct Lexicon {
    /// Phrases as words, with their tier; longest first.
    phrases: Vec<(Vec<String>, u8)>,
    intensifiers: Vec<Vec<String>>,
    diminishers: Vec<Vec<String>>,
}

/// What a message asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    /// 1 to 3.
    pub tier: u8,
    /// An order; otherwise the user is asked first.
    pub clear: bool,
}

#[derive(Debug)]
struct Token {
    word: String,
    clause: usize,
    sentence: usize,
}

impl Lexicon {
    /// Reads a `triggers.json`.
    ///
    /// # Errors
    /// The text is not such a file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let mut phrases = Vec::new();
        for (tier, list) in &file.tiers {
            let tier: u8 = tier.parse().map_err(|_| format!("tier {tier:?}"))?;
            phrases.extend(list.iter().map(|p| (words(p), tier.clamp(1, 3))));
        }
        let bare = file.bare_intensifier_tier.unwrap_or(2).clamp(1, 3);
        phrases.extend(file.bare_intensifiers.iter().map(|p| (words(p), bare)));
        phrases.retain(|(words, _)| !words.is_empty());
        phrases.sort_by_key(|(words, _)| std::cmp::Reverse(words.len()));
        let split = |list: &[String]| {
            list.iter()
                .map(|p| words(p))
                .filter(|w| !w.is_empty())
                .collect()
        };
        Ok(Self {
            phrases,
            intensifiers: split(&file.intensifiers),
            diminishers: split(&file.diminishers),
        })
    }

    /// The request `message` makes, `None` when it makes none.
    #[must_use]
    pub fn detect(&self, message: &str) -> Option<Trigger> {
        let tokens = tokenize(&strip(message));
        let mut best: Option<Trigger> = None;
        let mut negated = false;
        let mut at = 0;
        while at < tokens.len() {
            let Some((phrase, tier)) = self.phrases.iter().find(|(p, _)| matches(&tokens, at, p))
            else {
                at += 1;
                continue;
            };
            let end = at + phrase.len();
            // The intensifiers and diminishers directly before the phrase.
            let (mut start, mut up, mut down) = (at, false, false);
            loop {
                let before = |list: &[Vec<String>]| {
                    list.iter()
                        .find(|m| {
                            start >= m.len()
                                && matches(&tokens, start - m.len(), m)
                                && tokens[start - m.len()].clause == tokens[at].clause
                        })
                        .map(Vec::len)
                };
                if let Some(len) = before(&self.intensifiers) {
                    (start, up) = (start - len, true);
                } else if let Some(len) = before(&self.diminishers) {
                    (start, down) = (start - len, true);
                } else {
                    break;
                }
            }
            // A bare intensifier followed by a phrase only shifts that phrase.
            if self.intensifiers.contains(phrase)
                && self.phrases.iter().any(|(p, _)| matches(&tokens, end, p))
            {
                at = end;
                continue;
            }
            at = end;
            let first = &tokens[start];
            if tokens[..start]
                .iter()
                .rev()
                .take(3)
                .any(|t| t.sentence == first.sentence && NEGATIONS.contains(&t.word.as_str()))
            {
                negated = true;
                continue;
            }
            let next = tokens
                .get(end)
                .filter(|t| t.clause == tokens[end - 1].clause)
                .map(|t| t.word.as_str());
            let starts = tokens[..start]
                .iter()
                .rev()
                .take_while(|t| t.clause == first.clause)
                .all(|t| FILLERS.contains(&t.word.as_str()));
            let clear = next.is_some_and(|w| FOLLOWERS.contains(&w))
                || (starts && next.is_none_or(|w| OPENERS.contains(&w)));
            let tier = (tier + u8::from(up))
                .saturating_sub(u8::from(down))
                .clamp(1, 3);
            let found = Trigger { tier, clear };
            if best.is_none_or(|b| (found.clear, found.tier) > (b.clear, b.tier)) {
                best = Some(found);
            }
        }
        // A message that also says no is not plainly an order.
        best.map(|found| Trigger {
            clear: found.clear && !negated,
            ..found
        })
    }
}

fn matches(tokens: &[Token], at: usize, phrase: &[String]) -> bool {
    tokens.get(at..at + phrase.len()).is_some_and(|run| {
        run.iter()
            .zip(phrase)
            .all(|(token, word)| token.word == *word && token.clause == run[0].clause)
    })
}

fn words(text: &str) -> Vec<String> {
    tokenize(text).into_iter().map(|t| t.word).collect()
}

fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text
        .chars()
        .map(|c| if c == '’' { '\'' } else { c })
        .collect();
    let mut tokens = Vec::new();
    let (mut word, mut clause, mut sentence) = (String::new(), 0, 0);
    for (i, &c) in chars.iter().enumerate() {
        let inner_dot =
            c == '.' && !word.is_empty() && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric());
        if c.is_alphanumeric() || matches!(c, '\'' | '-' | '_' | '/') || inner_dot {
            word.extend(c.to_lowercase());
            continue;
        }
        push(&mut tokens, &mut word, clause, sentence);
        if matches!(c, '.' | '!' | '?' | '\n') {
            sentence += 1;
            clause += 1;
        } else if matches!(c, ';' | ':' | ',' | '(' | ')') {
            clause += 1;
        }
    }
    push(&mut tokens, &mut word, clause, sentence);
    tokens
}

fn push(tokens: &mut Vec<Token>, word: &mut String, clause: usize, sentence: usize) {
    let trimmed = word.trim_matches(['\'', '-']);
    if !trimmed.is_empty() {
        tokens.push(Token {
            word: trimmed.to_string(),
            clause,
            sentence,
        });
    }
    word.clear();
}

/// The message without code blocks, code spans, quoted text and `>` lines. What is opened and
/// never closed is dropped to the end (a lone single quote is an apostrophe).
fn strip(message: &str) -> String {
    let mut kept = String::new();
    let mut fence: Option<&str> = None;
    for line in message.lines() {
        let start = line.trim_start();
        if let Some(open) = fence {
            if start.starts_with(open) {
                fence = None;
            }
        } else if start.starts_with("```") {
            fence = Some("```");
        } else if start.starts_with("~~~") {
            fence = Some("~~~");
        } else if !(start.starts_with('>') || line.starts_with("    ") || line.starts_with('\t')) {
            kept.push_str(line);
        }
        kept.push('\n');
    }
    let chars: Vec<char> = kept.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let word_before = i > 0 && chars[i - 1].is_alphanumeric();
        let close = match c {
            '`' | '"' => Some(c),
            '“' => Some('”'),
            '«' => Some('»'),
            '‘' => Some('’'),
            '\'' if !word_before && chars.get(i + 1).is_some_and(|n| !n.is_whitespace()) => {
                Some('\'')
            }
            _ => None,
        };
        let Some(close) = close else {
            out.push(c);
            i += 1;
            continue;
        };
        let single = matches!(close, '\'' | '’');
        let end = (i + 1..chars.len()).find(|&j| {
            chars[j] == close && (!single || !chars.get(j + 1).is_some_and(|n| n.is_alphanumeric()))
        });
        // A placeholder word, so what surrounds the removed text does not join up.
        match end {
            Some(end) => {
                out.push_str(" _quoted_ ");
                i = end + 1;
            }
            None if c == '\'' => {
                out.push(c);
                i += 1;
            }
            None => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled() -> Lexicon {
        Lexicon::parse(include_str!(
            "../../../policy/imperium-doctrine/orchestrations/triggers.json"
        ))
        .unwrap()
    }

    fn found(text: &str) -> Option<(u8, bool)> {
        bundled().detect(text).map(|t| (t.tier, t.clear))
    }

    #[test]
    fn each_rung_presets_its_tier() {
        for (text, tier) in [
            ("cook", 1),
            ("mega cook", 2),
            ("swarm", 2),
            ("mega swarm", 3),
            ("ultracode", 3),
            ("quick swarm", 1),
            ("exa-swarm the repo", 3),
            ("peta", 3),
        ] {
            assert_eq!(found(text), Some((tier, true)), "{text}");
        }
    }

    #[test]
    fn orders_are_clear() {
        for text in [
            "cook this",
            "let it cook on the review",
            "swarm the roadmap",
            "Please fan out on the CI failures",
            "send the army at this bug",
            "go full send",
            "ultracode it",
        ] {
            assert!(found(text).is_some_and(|(_, clear)| clear), "{text}");
        }
    }

    #[test]
    fn other_hits_are_borderline() {
        for text in [
            "a swarm of bees",
            "cook dinner recipe ideas",
            "how does swarm work",
        ] {
            assert!(found(text).is_some_and(|(_, clear)| !clear), "{text}");
        }
        assert_eq!(found("what is a fan-out query"), None);
        assert_eq!(found("cooking with swarms"), None);
    }

    #[test]
    fn negated_matches_do_nothing() {
        for text in [
            "do not swarm this",
            "don’t cook it",
            "never ultracode this",
            "stop, no swarm",
            "please do not mega swarm the repo",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
    }

    #[test]
    fn quoted_and_code_matches_do_nothing() {
        for text in [
            "the word \"swarm\" is odd",
            "the word 'swarm the roadmap' is odd",
            "the word “cook this” is odd",
            "run `swarm the roadmap` later",
            "see\n```\nswarm this\n```\n",
            "see\n```\nswarm this",
            "> swarm this\nwhat does that mean",
            "it said \"swarm this",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
        assert!(found("it's broken, swarm it").is_some());
    }
}
