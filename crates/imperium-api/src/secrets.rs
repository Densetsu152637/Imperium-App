//! The one secret matcher: where text seems to hold a credential, and how sure that is. Memory
//! refuses any finding; an Auto-fix reply asks first, and an export names, a certain one.
//!
//! A best-effort check, not a scanner: a secret with none of these shapes is not found. No
//! finding holds the text it matched, only where it is and what kind it is.

use std::borrow::Cow;
use std::ops::Range;

use imperium_cloud_client::key::{self, LIVE_PREFIX, MIN_MASKED_RUN, TEST_PREFIX};

/// What [`redact`] puts where a finding was.
const MASK: &str = "[redacted]";

/// How sure a [`Finding`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Certainty {
    /// The shape real credentials have: a known prefix with a long enough body, an Imperium key,
    /// a private key, a JSON web token, a password in a URL.
    Certain,
    /// Only looks like it could be one: a looser prefix match or a long token-like string.
    Heuristic,
}

/// One stretch of text that seems to be a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The bytes of the text that matched, on character boundaries.
    pub span: Range<usize>,
    /// The kind of secret, such as `a GitHub token`.
    pub what: &'static str,
    /// How sure the match is.
    pub certainty: Certainty,
}

/// Every finding in `text`, ordered by where it starts (a certain one first at the same place).
/// Findings of different shapes may overlap.
pub fn find(text: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    imperium_keys(text, &mut found);
    private_keys(text, &mut found);
    url_passwords(text, &mut found);
    for (start, word) in words(text) {
        found.extend(in_word(start, word));
    }
    found.sort_by_key(|f| (f.span.start, f.certainty, std::cmp::Reverse(f.span.end)));
    found
}

/// What the first certain finding in `text` is, if there is one.
pub fn certain(text: &str) -> Option<&'static str> {
    find(text)
        .iter()
        .find(|f| f.certainty == Certainty::Certain)
        .map(|f| f.what)
}

/// What `text` seems to hold, if anything: a certain finding before a heuristic one.
pub fn any(text: &str) -> Option<&'static str> {
    find(text)
        .iter()
        .min_by_key(|f| f.certainty)
        .map(|f| f.what)
}

/// `text` with every finding, certain or not, replaced by `[redacted]`.
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut spans = find(text).into_iter().map(|f| f.span);
    let Some(mut open) = spans.next() else {
        return Cow::Borrowed(text);
    };
    let mut out = String::new();
    let mut copied = 0;
    for span in spans {
        if span.start < open.end {
            open.end = open.end.max(span.end);
        } else {
            out.push_str(&text[copied..open.start]);
            out.push_str(MASK);
            copied = open.end;
            open = span;
        }
    }
    out.push_str(&text[copied..open.start]);
    out.push_str(MASK);
    out.push_str(&text[open.end..]);
    Cow::Owned(out)
}

/// `text` with every Imperium Cloud key (`imk_live_…`, `imk_test_…`, whole or cut short)
/// masked, and nothing else: see `imperium_cloud_client::key::redact`.
pub fn mask_keys(text: &str) -> Cow<'_, str> {
    key::redact(text)
}

/// [`mask_keys`] for a window cut out of longer text, whose edges may cut a key in two: see
/// `imperium_cloud_client::key::redact_window`.
pub fn mask_keys_in_window(text: &str, cut_front: bool, cut_back: bool) -> Cow<'_, str> {
    key::redact_window(text, cut_front, cut_back)
}

fn certain_at(span: Range<usize>, what: &'static str) -> Finding {
    Finding {
        span,
        what,
        certainty: Certainty::Certain,
    }
}

/// The Imperium keys [`mask_keys`] masks: a prefix and a long enough base62 run, which ends
/// where another key's prefix begins.
fn imperium_keys(text: &str, found: &mut Vec<Finding>) {
    let bytes = text.as_bytes();
    let starts_a_key = |at: usize| {
        bytes[at..].starts_with(LIVE_PREFIX.as_bytes())
            || bytes[at..].starts_with(TEST_PREFIX.as_bytes())
    };
    for start in 0..bytes.len() {
        if !starts_a_key(start) {
            continue;
        }
        let body = start + LIVE_PREFIX.len();
        let mut end = body;
        while end < bytes.len()
            && bytes[end].is_ascii_alphanumeric()
            && (end == body || !starts_a_key(end))
        {
            end += 1;
        }
        if end - body >= MIN_MASKED_RUN {
            found.push(certain_at(start..end, "an Imperium API key"));
        }
    }
}

/// PEM private keys: each block from its `-----BEGIN` to the end of its `-----END` line, or to
/// the end of the text when that line is missing. An `-----END` line cut short ends the block
/// where the line does, or where another `-----BEGIN` starts on it. Only in text that names a
/// private key.
fn private_keys(text: &str, found: &mut Vec<Finding>) {
    const BEGIN: &str = "-----BEGIN";
    const END: &str = "-----END";
    if !text.contains("PRIVATE KEY-----") {
        return;
    }
    let mut at = 0;
    while let Some(begin) = text[at..].find(BEGIN) {
        let start = at + begin;
        let body = start + BEGIN.len();
        let end = text[body..].find(END).map_or(text.len(), |close| {
            let label = body + close + END.len();
            // The closing dashes are looked for on the END line only, and before another block:
            // a cut line must not take the next block's opening dashes and hide that block.
            let line = text[label..].split('\n').next().unwrap_or_default();
            let line = &line[..line.find(BEGIN).unwrap_or(line.len())];
            label + line.find("-----").map_or(line.len(), |dashes| dashes + 5)
        });
        found.push(certain_at(start..end, "a private key"));
        at = end;
    }
}

/// Where the authority of a URL ends in `rest` (the text after `scheme://`): at the first `/`,
/// `?` or `#`, which is where git and curl end the host, or at a character no URL holds (a
/// backslash, a quote, an angle bracket, white space) when the text is not a clean URL. The one
/// parser every check of a remote's host goes through, so none ends the host later than git does
/// (`https://evil.com?@github.com/o/r` is a host `evil.com`, not `github.com`).
pub fn authority_end(rest: &str) -> usize {
    rest.find(|c: char| {
        c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | '\\' | '`' | '<' | '>')
    })
    .unwrap_or(rest.len())
}

/// The password of each `scheme://user:password@host` with a non-empty user, password and host.
fn url_passwords(text: &str, found: &mut Vec<Finding>) {
    for (at, separator) in text.match_indices("://") {
        let start = at + separator.len();
        let rest = &text[start..];
        let authority = &rest[..authority_end(rest)];
        if let Some((userinfo, host)) = authority.rsplit_once('@')
            && !host.is_empty()
            && let Some((user, password)) = userinfo.split_once(':')
            && !user.is_empty()
            && !password.is_empty()
        {
            let from = start + user.len() + 1;
            found.push(certain_at(
                from..from + password.len(),
                "a password in a URL",
            ));
        }
    }
}

fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || "\"'`=:,;()[]{}<>".contains(c)
}

/// The words of `text`, each with the byte it starts at.
fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive(is_delimiter).map(move |piece| {
        let start = at;
        at += piece.len();
        (start, piece.strip_suffix(is_delimiter).unwrap_or(piece))
    })
}

/// Which bytes the body after a known prefix may hold.
#[derive(Clone, Copy)]
enum Body {
    /// Letters, digits, `_` and `-`.
    Any,
    /// Letters and digits only, so identifiers with underscores do not match.
    Alnum,
    /// Capital letters and digits only, as AWS key ids are.
    Upper,
}

/// (prefix, kind, shortest body, body shape, exact body length when the format has one)
const PREFIXES: &[(&str, &str, usize, Body, Option<usize>)] = &[
    ("sk-ant-", "an Anthropic API key", 16, Body::Any, None),
    ("sk-", "an API key", 16, Body::Any, None),
    ("sk_live_", "a Stripe key", 16, Body::Alnum, None),
    ("sk_test_", "a Stripe key", 16, Body::Alnum, None),
    ("rk_live_", "a Stripe key", 16, Body::Alnum, None),
    ("ghp_", "a GitHub token", 16, Body::Any, None),
    ("gho_", "a GitHub token", 16, Body::Any, None),
    ("ghs_", "a GitHub token", 16, Body::Any, None),
    ("ghu_", "a GitHub token", 16, Body::Any, None),
    ("ghr_", "a GitHub token", 16, Body::Any, None),
    ("github_pat_", "a GitHub token", 16, Body::Any, None),
    ("glpat-", "a GitLab token", 16, Body::Any, None),
    ("xoxb-", "a Slack token", 16, Body::Any, None),
    ("xoxp-", "a Slack token", 16, Body::Any, None),
    ("xoxa-", "a Slack token", 16, Body::Any, None),
    ("xoxs-", "a Slack token", 16, Body::Any, None),
    ("AKIA", "an AWS key", 16, Body::Upper, Some(16)),
    ("ASIA", "an AWS key", 16, Body::Upper, Some(16)),
    ("AIza", "a Google API key", 16, Body::Any, None),
    ("hf_", "a Hugging Face token", 30, Body::Alnum, None),
    ("npm_", "an npm token", 36, Body::Alnum, Some(36)),
];

/// Prefixes that make a word suspect whatever follows them, if it is long enough.
const LOOSE_PREFIXES: &[(&str, &str)] = &[
    ("-----BEGIN", "a private key"),
    ("sk-", "an API key"),
    ("ghp_", "a GitHub token"),
    ("github_pat_", "a GitHub token"),
    ("xox", "a Slack token"),
    ("AKIA", "an AWS key"),
    ("AIza", "a Google API key"),
    ("hf_", "a Hugging Face token"),
];

/// The finding one word makes, if any.
fn in_word(start: usize, word: &str) -> Option<Finding> {
    let whole = start..start + word.len();
    for &(prefix, what, shortest, shape, exact) in PREFIXES {
        // The first `.`-separated part decides, so the end of a sentence or a file's extension
        // cannot hide a token. What follows a `.` may still be secret, so it is covered too.
        if let Some(body) = word.strip_prefix(prefix)
            && let Some(body) = body.split('.').next()
            && body.len() >= shortest
            && exact.is_none_or(|len| body.len() == len)
            && body.bytes().all(|b| match shape {
                Body::Any => b.is_ascii_alphanumeric() || b == b'_' || b == b'-',
                Body::Alnum => b.is_ascii_alphanumeric(),
                Body::Upper => b.is_ascii_uppercase() || b.is_ascii_digit(),
            })
        {
            return Some(certain_at(start..start + dotted_token_end(word), what));
        }
    }
    // A JWT: three base64url parts, the first a JSON header ("eyJ").
    if word.starts_with("eyJ") {
        let token = word.trim_end_matches('.');
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|part| part.len() >= 8) {
            return Some(certain_at(start..start + token.len(), "a JSON web token"));
        }
    }
    let heuristic = |what| Finding {
        span: whole.clone(),
        what,
        certainty: Certainty::Heuristic,
    };
    for &(prefix, what) in LOOSE_PREFIXES {
        if word.starts_with(prefix) && word.len() >= prefix.len() + 16 {
            return Some(heuristic(what));
        }
    }
    if word.starts_with("-----BEGIN") {
        return Some(heuristic("a private key"));
    }
    token_like(word).then(|| heuristic("a long token-like string"))
}

/// Where a prefixed token ends in its word: the whole word, but for the dots that end a sentence
/// and a short plain file extension.
fn dotted_token_end(word: &str) -> usize {
    let token = word.trim_end_matches('.');
    match token.rsplit_once('.') {
        Some((stem, extension))
            if (1..=5).contains(&extension.len())
                && extension.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            stem.len()
        }
        _ => token.len(),
    }
}

/// A long unbroken run of key-like characters with both letters and digits. Never a 40 or 64
/// character hex hash (a git commit, a checksum).
fn token_like(word: &str) -> bool {
    let hash = matches!(word.len(), 40 | 64) && word.bytes().all(|b| b.is_ascii_hexdigit());
    !hash
        && word.len() >= 32
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
        && word.bytes().any(|b| b.is_ascii_digit())
        && word.bytes().any(|b| b.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests;

/// What stands in for a secret in a request to a hosted model.
pub const HOSTED_MASK: &str = "[redacted]";

/// `text` with every certain finding, and every span `known` names (the secrets this daemon
/// holds), replaced by [`HOSTED_MASK`], and how many places were replaced. The same text always
/// gives the same result, so a provider's prompt cache stays valid. A passage that only looks
/// like a secret is left as it is. The engine's request filter and a preview of it both use this.
pub fn mask_hosted<'a>(
    text: &'a str,
    known: &dyn Fn(&str) -> Vec<Range<usize>>,
) -> (Cow<'a, str>, usize) {
    let mut spans: Vec<Range<usize>> = find(text)
        .into_iter()
        .filter(|finding| finding.certainty == Certainty::Certain)
        .map(|finding| finding.span)
        .chain(known(text))
        .filter(|span| !span.is_empty() && text.get(span.clone()).is_some())
        .collect();
    if spans.is_empty() {
        return (Cow::Borrowed(text), 0);
    }
    spans.sort_by_key(|span| (span.start, span.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(spans.len());
    for span in spans {
        match merged.last_mut() {
            Some(last) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for span in &merged {
        out.push_str(&text[at..span.start]);
        out.push_str(HOSTED_MASK);
        at = span.end;
    }
    out.push_str(&text[at..]);
    (Cow::Owned(out), merged.len())
}

#[cfg(test)]
mod hosted_tests {
    use super::*;

    #[test]
    fn known_values_are_masked_the_same_way_every_time() {
        let known = |text: &str| -> Vec<Range<usize>> {
            text.match_indices("hunter2-hunter2")
                .map(|(at, value)| at..at + value.len())
                .collect()
        };
        let text = "a hunter2-hunter2 b";
        let (masked, count) = mask_hosted(text, &known);
        assert_eq!((&*masked, count), ("a [redacted] b", 1));
        assert_eq!(mask_hosted(text, &known).0, masked);
        assert_eq!(text, "a hunter2-hunter2 b");
    }
}
