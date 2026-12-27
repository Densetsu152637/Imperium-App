//! What a memory entry says about its own use (`share`, `confidence`), and the one guard for
//! sending an entry off this machine ([`may_send_off_machine`]).
//!
//! A global entry holds the two fields in its front matter, a section of `Memory.md` in comments
//! directly under its heading and description line, one a line:
//!
//! ```markdown
//! ## staging-reset
//! _How staging is reset (project)_
//! <!-- share: local-only; confidence: inferred -->
//! ```
//!
//! Both are optional, and an entry without them is as it was before they existed. A value nobody
//! defined reads as the careful one: `share` as local-only, `confidence` as inferred. A mark
//! written in another place (any other comment of the section, one on its heading line too, or an
//! indented front matter key) can only make an entry more careful, never less.

use crate::Entry;

/// The entry field that says whether the entry may leave the machine.
pub(crate) const SHARE: &str = "share";

/// The entry field that says who stands behind the entry.
pub(crate) const CONFIDENCE: &str = "confidence";

/// Whether an entry may leave the machine, as far as the entry itself says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Share {
    /// No mark: the `memory.cloud` setting decides.
    #[default]
    Default,
    /// Never sent to a hosted service, whatever the setting.
    LocalOnly,
}

impl Share {
    pub fn as_str(self) -> &'static str {
        match self {
            Share::Default => "default",
            Share::LocalOnly => "local-only",
        }
    }

    /// The value of a `share` field that is there: anything but a plain `default` keeps the entry
    /// on the machine, so a misspelt or empty mark does not send it out.
    pub(crate) fn parse(value: &str) -> Self {
        match plain(value).as_str() {
            "default" => Share::Default,
            _ => Share::LocalOnly,
        }
    }
}

/// Who stands behind an entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Confidence {
    /// The user wrote or approved it; also what an entry without the field is.
    #[default]
    Confirmed,
    /// An agent concluded it and nobody approved the text.
    Inferred,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::Confirmed => "confirmed",
            Confidence::Inferred => "inferred",
        }
    }

    /// The value of a `confidence` field that is there: anything but a plain `confirmed` is
    /// inferred.
    pub(crate) fn parse(value: &str) -> Self {
        match plain(value).as_str() {
            "confirmed" => Confidence::Confirmed,
            _ => Confidence::Inferred,
        }
    }
}

/// `name` as Imperium spells it when it names `share` or `confidence`, whatever its case and
/// quotes: a mark spelled another way is still the user's mark. `None` for any other field.
pub(crate) fn key(name: &str) -> Option<&'static str> {
    let name = name.trim().trim_matches(['"', '\'']).trim();
    [SHARE, CONFIDENCE]
        .into_iter()
        .find(|key| name.eq_ignore_ascii_case(key))
}

/// `value` without a trailing ` # comment`, quotes and case.
fn plain(value: &str) -> String {
    let value = value.split(" #").next().unwrap_or_default();
    value
        .trim()
        .trim_matches(['"', '\''])
        .trim()
        .to_ascii_lowercase()
}

/// `share` and `confidence` among `fields`, (name, value) pairs. When one is repeated, the
/// careful value wins. Names are read as [`key`] reads them.
pub(crate) fn read<'a>(
    fields: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> (Share, Confidence) {
    let mut share = Share::default();
    let mut confidence = Confidence::default();
    for (name, value) in fields {
        match key(name) {
            Some(SHARE) if Share::parse(value) == Share::LocalOnly => share = Share::LocalOnly,
            Some(CONFIDENCE) if Confidence::parse(value) == Confidence::Inferred => {
                confidence = Confidence::Inferred;
            }
            _ => {}
        }
    }
    (share, confidence)
}

/// What the `memory.cloud` setting lets reach a hosted service. The setting's own type is in
/// `imperium-config`, which this crate does not depend on; [`Cloud::parse`] reads its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cloud {
    /// Whole entries.
    Allow,
    /// Names and descriptions, not bodies.
    IndexOnly,
    /// Nothing.
    Deny,
}

impl Cloud {
    /// The setting's text (`allow`, `index-only` or `deny`); anything else denies.
    pub fn parse(text: &str) -> Self {
        match text {
            "allow" => Cloud::Allow,
            "index-only" => Cloud::IndexOnly,
            _ => Cloud::Deny,
        }
    }
}

/// Whether `entry`, body included, may be sent to a hosted service: only when `memory.cloud` is
/// `allow` and the entry is not `share: local-only`. Every call that would send an entry to a
/// hosted endpoint (embedding, reranking, a model working on the memories) asks this first. It
/// does not govern what is put into a chat model's prompt.
pub fn may_send_off_machine(entry: &Entry, cloud: Cloud) -> bool {
    cloud == Cloud::Allow && entry.share != Share::LocalOnly
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(share: Share) -> Entry {
        Entry {
            name: "a".into(),
            description: "d".into(),
            kind: "project".into(),
            scope: crate::Scope::Global,
            created: String::new(),
            source: String::new(),
            body: "b".into(),
            private: false,
            share,
            confidence: Confidence::Confirmed,
            meta: Default::default(),
            path: std::path::PathBuf::new(),
        }
    }

    #[test]
    fn an_entry_leaves_the_machine_only_when_the_setting_and_the_entry_allow_it() {
        for (cloud, share, sent) in [
            ("allow", Share::Default, true),
            ("allow", Share::LocalOnly, false),
            ("index-only", Share::Default, false),
            ("index-only", Share::LocalOnly, false),
            ("deny", Share::Default, false),
            ("deny", Share::LocalOnly, false),
        ] {
            assert_eq!(
                may_send_off_machine(&entry(share), Cloud::parse(cloud)),
                sent,
                "memory.cloud = {cloud}, share {}",
                share.as_str()
            );
        }
    }

    #[test]
    fn a_setting_nobody_defined_denies() {
        for text in ["", "Allow", "yes", "index_only"] {
            assert_eq!(Cloud::parse(text), Cloud::Deny, "{text:?}");
        }
    }

    #[test]
    fn absent_fields_are_the_defaults_and_unknown_values_the_careful_ones() {
        assert_eq!(read([]), (Share::Default, Confidence::Confirmed));
        for (value, share) in [
            ("default", Share::Default),
            ("\"default\" # as the setting says", Share::Default),
            ("local-only", Share::LocalOnly),
            ("Local-Only # keep here", Share::LocalOnly),
            ("local only", Share::LocalOnly),
            ("", Share::LocalOnly),
        ] {
            assert_eq!(read([(SHARE, value)]).0, share, "{value:?}");
        }
        for (value, confidence) in [
            ("confirmed", Confidence::Confirmed),
            ("confirmed # the user said so", Confidence::Confirmed),
            ("inferred", Confidence::Inferred),
            ("maybe", Confidence::Inferred),
        ] {
            assert_eq!(read([(CONFIDENCE, value)]).1, confidence, "{value:?}");
        }
        let repeated = [(SHARE, "local-only"), (SHARE, "default")];
        assert_eq!(read(repeated).0, Share::LocalOnly);
        for name in ["Share", "SHARE", " share ", "\"share\"", "'Share'"] {
            assert_eq!(read([(name, "local-only")]).0, Share::LocalOnly, "{name:?}");
        }
        assert_eq!(read([("shared", "local-only")]).0, Share::Default);
    }
}
