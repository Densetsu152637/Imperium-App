//! Every fake secret is built from parts, so scanners do not flag this file, and no assertion
//! message holds the text under test: a case is named by its label or number.

use super::*;

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";
const DIGITS: &str = "0123456789";

fn join(parts: &[&str]) -> String {
    parts.concat()
}

fn body() -> String {
    join(&["aB3dE5gH7jK9", "mN1pQ3sT5vW7", "yZ012345"])
}

/// (label, text before, secret, text after, certainty): the union of what the four matchers this
/// one replaces looked for (key masking, memory, Auto-fix replies and the export warning).
fn cases() -> Vec<(&'static str, &'static str, String, &'static str, Certainty)> {
    use Certainty::{Certain, Heuristic};
    let long = join(&[LOWER, DIGITS]);
    let upper = join(&["ABCDEFGH", "IJKLMNOP"]);
    let mut cases = Vec::new();
    for (label, prefix) in [
        ("anthropic", "sk-ant-"),
        ("openai", "sk-"),
        ("stripe live", "sk_live_"),
        ("stripe test", "sk_test_"),
        ("stripe restricted", "rk_live_"),
        ("github ghp", "ghp_"),
        ("github gho", "gho_"),
        ("github ghs", "ghs_"),
        ("github ghu", "ghu_"),
        ("github ghr", "ghr_"),
        ("github pat", "github_pat_"),
        ("gitlab", "glpat-"),
        ("slack b", "xoxb-"),
        ("slack p", "xoxp-"),
        ("slack a", "xoxa-"),
        ("slack s", "xoxs-"),
        ("google", "AIza"),
        ("hugging face", "hf_"),
        ("npm", "npm_"),
    ] {
        cases.push((label, "key ", join(&[prefix, &long]), " end", Certain));
    }
    for (label, prefix) in [("aws", "AKIA"), ("aws session", "ASIA")] {
        cases.push((label, "id=", join(&[prefix, &upper]), "\n", Certain));
    }
    cases.extend([
        (
            "live key",
            "a ",
            join(&["imk_", "live_", &body(), "abcdef"]),
            " b",
            Certain,
        ),
        (
            "cut test key",
            "see ",
            join(&["imk_", "test_", &body()[..16]]),
            "…",
            Certain,
        ),
        (
            "private key",
            "cat:\n",
            join(&[
                "-----BEGIN OPENSSH ",
                "PRIVATE KEY-----\nMIIE\n-----END OPENSSH ",
                "PRIVATE KEY-----",
            ]),
            "\ndone",
            Certain,
        ),
        (
            "cut private key",
            "",
            join(&["-----BEGIN RSA ", "PRIVATE KEY-----\nMIIE"]),
            "",
            Certain,
        ),
        (
            "jwt",
            "Authorization: Bearer ",
            join(&[
                "eyJ",
                "hbGciOiJIUzI1NiJ9",
                ".eyJzdWIiOiIxMjM0NTYifQ",
                ".c2lnbmF0dXJl",
            ]),
            ".",
            Certain,
        ),
        (
            "url password",
            "postgres://admin:",
            join(&["hun", "ter2"]),
            "@db.internal:5432/app",
            Certain,
        ),
        (
            "encoded url password",
            "see 'mongodb+srv://u:",
            join(&["p%40", "ss"]),
            "@cluster0.example.net'",
            Certain,
        ),
        (
            "loose sk",
            "",
            join(&["sk-", "abc.def.", LOWER]),
            "",
            Heuristic,
        ),
        ("loose ghp", "", join(&["ghp_", LOWER, "!"]), "", Heuristic),
        (
            "ghp at a sentence's end",
            "",
            join(&["ghp_", LOWER]),
            ".",
            Certain,
        ),
        (
            "ghp as a file's name",
            "",
            join(&["ghp_", LOWER]),
            ".txt",
            Certain,
        ),
        ("loose slack", "", join(&["xox", "-", LOWER]), "", Heuristic),
        ("loose aws", "", join(&["AKIA", "_", LOWER]), "", Heuristic),
        (
            "loose hugging face",
            "",
            join(&["hf_", "hub_download_from_the_dir"]),
            "",
            Heuristic,
        ),
        ("loose pem", "", join(&["-----", "BEGIN"]), " X", Heuristic),
        ("token-like", "value ", long.clone(), " end", Heuristic),
        (
            "long hex",
            "value ",
            join(&["0123456789abcdef", "0123456789abcdef"]),
            "",
            Heuristic,
        ),
    ]);
    cases
}

#[test]
fn every_shape_the_old_matchers_knew_is_found_and_redacted() {
    for (label, before, secret, after, certainty) in cases() {
        let text = join(&[before, &secret, after]);
        let span = before.len()..before.len() + secret.len();
        assert!(
            find(&text)
                .iter()
                .any(|f| f.span == span && f.certainty == certainty),
            "{label}: no finding with the exact span"
        );
        assert!(!redact(&text).contains(&secret), "{label}: not redacted");
        assert!(any(&text).is_some(), "{label}: nothing reported");
        assert_eq!(
            certain(&text).is_some(),
            certainty == Certainty::Certain,
            "{label}: certainty"
        );
    }
}

#[test]
fn a_dotted_tail_after_a_token_is_masked_with_it() {
    let token = join(&["sk-", "abcdefghijklmnop1234", ".S3cretTail98765"]);
    let text = format!("key {token}. done");
    for masked in [redact(&text), mask_hosted(&text, &|_| Vec::new()).0] {
        assert!(!masked.contains("S3cretTail"), "{masked}");
        assert!(masked.ends_with(". done"), "{masked}");
    }
}

#[test]
fn a_cut_end_line_does_not_hide_the_next_private_key() {
    let begin = join(&["-----BEGIN RSA ", "PRIVATE KEY-----"]);
    let end = join(&["-----END RSA ", "PRIVATE KEY-----"]);
    // A '/' keeps the bodies from looking like tokens, so only the block can cover them.
    let first_body = join(&["MIIE/", "first/", "body"]);
    let second_body = join(&["MIIE/", "second/", "body"]);
    let second = join(&[&begin, "\n", &second_body, "\n", &end]);
    for (label, cut) in [
        ("cut label", "-----END RSA PRIV…\n"),
        ("cut label, CRLF", "-----END RSA PRIV…\r\n"),
        ("bare end", "-----END\n"),
        ("no line break", "-----END RSA PRIV"),
        ("cut dashes", "-----END RSA PRIVATE KEY---"),
    ] {
        let text = join(&[&begin, "\n", &first_body, "\n", cut, &second, "\ndone"]);
        let span = text.len() - second.len() - "\ndone".len()..text.len() - "\ndone".len();
        assert!(
            find(&text)
                .iter()
                .any(|f| f.span == span && f.certainty == Certainty::Certain),
            "{label}: no finding with the second block's span"
        );
        let redacted = redact(&text);
        assert!(!redacted.contains(&first_body), "{label}: first body");
        assert!(!redacted.contains(&second_body), "{label}: second body");
        assert!(redacted.ends_with("\ndone"), "{label}: text after");
    }
}

#[test]
fn ordinary_text_has_no_certain_finding() {
    let texts = [
        "see docs/backlog.md and https://example.com/a/b",
        "see https://example.com/a/b and hf_ or npm_ alone",
        "Renamed the greeting; see sk-learn docs.",
        "ssh://git@github.com/owner/repo.git",
        "https://user@example.com/path",
        "postgres://user:@host/db",
        "a.b.c and eyJ.x.y and 1.2.3",
        "npm_config and AIza and the sk_live_ prefix",
        "mail me at user:name@example.com",
        "sk-short imk_live_short imk_test_",
        "npm_config_registry_url_value_here",
        "hf_hub_download_from_the_cache_dir",
        "ASIA_PACIFIC_REGION_SETTINGS AKIA_is_a_prefix_only ASIAPACIFICREGION",
    ];
    for (case, text) in texts.iter().enumerate() {
        assert_eq!(certain(text), None, "case {case}");
    }
    assert_eq!(any(texts[0]), None);
    assert!(matches!(redact(texts[0]), Cow::Borrowed(_)));
}

/// A small seeded generator, so a failure repeats.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit as u64).unwrap_or(0)
    }

    fn pick(&mut self, alphabet: &str, length: usize) -> String {
        (0..length)
            .map(|_| char::from(alphabet.as_bytes()[self.below(alphabet.len())]))
            .collect()
    }

    fn filler(&mut self) -> String {
        const WORDS: [&str; 9] = ["the", "key", "é", "漢字", "\n", ",", "(x)", "a.b", "\t"];
        (0..self.below(5))
            .map(|_| WORDS[self.below(WORDS.len())])
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[test]
fn spans_cover_exactly_the_matched_text() {
    let alnum = join(&[LOWER, DIGITS]);
    let mut random = Random(0x5EED_0A11);
    for round in 0..500 {
        let (before, secret, after) = match round % 4 {
            0 => {
                let length = 16 + random.below(30);
                let secret = join(&["ghp_", &random.pick(&alnum, length)]);
                (" ".to_string(), secret, " ".to_string())
            }
            1 => {
                let length = 16 + random.below(22);
                let secret = join(&["imk_", "live_", &random.pick(&alnum, length)]);
                (" ".to_string(), secret, " ".to_string())
            }
            2 => {
                let parts = [(); 3].map(|()| {
                    let length = 8 + random.below(20);
                    random.pick(&alnum, length)
                });
                let secret = join(&["eyJ", &parts.join(".")]);
                (" ".to_string(), secret, " ".to_string())
            }
            _ => {
                let length = 1 + random.below(20);
                let secret = random.pick(&alnum, length);
                (" db://me:".to_string(), secret, "@host/x ".to_string())
            }
        };
        let before = join(&[&random.filler(), &before]);
        let text = join(&[&before, &secret, &after, &random.filler()]);
        let found = find(&text);
        let span = before.len()..before.len() + secret.len();
        assert!(!found.is_empty(), "round {round}: nothing found");
        assert!(found.iter().all(|f| f.span == span), "round {round}: span");
        // Only the span is masked: a short secret may also appear in the text around it.
        let masked = join(&[&before, MASK, &text[span.end..]]);
        assert!(redact(&text) == masked, "round {round}: redaction");
    }
}

#[test]
fn a_hex_hash_of_40_or_64_characters_never_matches() {
    let mut random = Random(0x0BAD_CAFE);
    for round in 0..500 {
        let length = if round % 2 == 0 { 40 } else { 64 };
        let alphabet = if round % 4 < 2 {
            "0123456789abcdef"
        } else {
            "0123456789ABCDEF"
        };
        let hash = random.pick(alphabet, length);
        for text in [
            hash.clone(),
            format!("commit {hash}."),
            format!("sha256:{hash}"),
            format!("rev={hash}\n"),
        ] {
            assert_eq!(find(&text).len(), 0, "round {round}");
        }
    }
}

#[test]
fn findings_that_overlap_are_redacted_once() {
    let key = join(&["imk_", "live_", &body(), "abcdef"]);
    let text = join(&["a x-", &key, "-y b"]);
    assert!(redact(&text) == "a [redacted] b");
}

/// The cloud crate's own examples, with the output written out.
#[test]
fn key_masking_is_unchanged() {
    let live = join(&["imk_", "live_", &body(), "abcdef"]);
    let prefix = &live[..LIVE_PREFIX.len()];
    let masked = join(&[prefix, "...cdef"]);
    let cut = join(&[prefix, "..."]);
    for (case, (text, expected)) in [
        (live.clone(), masked.clone()),
        (join(&[&live, &live]), join(&[&masked, &masked])),
        (join(&[&live, "EXTRA"]), cut.clone()),
        (
            join(&["see ", &live[..LIVE_PREFIX.len() + 16], "…"]),
            join(&["see ", &cut, "…"]),
        ),
        (
            "c imk_live_short imk_test_".to_string(),
            "c imk_live_short imk_test_".to_string(),
        ),
        (join(&["ghp_", LOWER]), join(&["ghp_", LOWER])),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(mask_keys(&text) == expected, "case {case}");
    }
    assert!(mask_keys_in_window("plain page", true, true) == "plain page");
    assert!(mask_keys_in_window(&live[..20], false, true) == cut);
    assert!(mask_keys_in_window(&live[20..], true, false) == "...");
}
