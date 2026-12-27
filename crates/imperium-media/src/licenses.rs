//! VOICE/LICENSE: the licence manifest of the voice and speech models (`voices.toml`). Whatever
//! downloads a model or offers a voice calls [`check`] first and shows the attribution it returns.

use serde::Deserialize;

const MANIFEST: &str = include_str!("../voices.toml");

/// The only licences a model or voice may carry, by SPDX identifier. None of them has a
/// non-commercial or no-derivatives term.
pub const ALLOWED_LICENSES: [&str; 7] = [
    "Apache-2.0",
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "CC0-1.0",
    "CC-BY-4.0",
];

/// The ids Imperium offers for download or in a picker. Each needs an entry that passes [`check`].
pub const CATALOGUE: &[&str] = &[
    "whisper-tiny",
    "whisper-base",
    "whisper-small",
    "whisper-large-v3-turbo-q5_0",
    "kokoro-82m",
    "kokoro-af_alloy",
    "kokoro-af_aoede",
    "kokoro-af_bella",
    "kokoro-af_heart",
    "kokoro-af_jessica",
    "kokoro-af_kore",
    "kokoro-af_nicole",
    "kokoro-af_nova",
    "kokoro-af_river",
    "kokoro-af_sarah",
    "kokoro-af_sky",
    "kokoro-am_adam",
    "kokoro-am_echo",
    "kokoro-am_eric",
    "kokoro-am_fenrir",
    "kokoro-am_liam",
    "kokoro-am_michael",
    "kokoro-am_onyx",
    "kokoro-am_puck",
    "kokoro-am_santa",
    "kokoro-bf_alice",
    "kokoro-bf_emma",
    "kokoro-bf_isabella",
    "kokoro-bf_lily",
    "kokoro-bm_daniel",
    "kokoro-bm_fable",
    "kokoro-bm_george",
    "kokoro-bm_lewis",
    "kokoro-ef_dora",
    "kokoro-em_alex",
    "kokoro-em_santa",
    "kokoro-ff_siwis",
    "kokoro-hf_alpha",
    "kokoro-hf_beta",
    "kokoro-hm_omega",
    "kokoro-hm_psi",
    "kokoro-if_sara",
    "kokoro-im_nicola",
    "kokoro-jf_alpha",
    "kokoro-jf_gongitsune",
    "kokoro-jf_nezumi",
    "kokoro-jf_tebukuro",
    "kokoro-jm_kumo",
    "kokoro-pf_dora",
    "kokoro-pm_alex",
    "kokoro-pm_santa",
    "kokoro-zf_xiaobei",
    "kokoro-zf_xiaoni",
    "kokoro-zf_xiaoxiao",
    "kokoro-zf_xiaoyi",
    "kokoro-zm_yunjian",
    "kokoro-zm_yunxi",
    "kokoro-zm_yunxia",
    "kokoro-zm_yunyang",
];

/// One entry of the manifest.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelEntry {
    pub id: String,
    /// `speech-to-text`, `text-to-speech` or `voice`.
    pub kind: String,
    /// The file, at the pinned revision.
    pub source_url: String,
    /// The publisher's revision (a commit), never a branch.
    pub version: String,
    /// The SPDX identifier.
    pub license: String,
    /// Shown wherever the model or voice is offered.
    pub attribution: String,
    pub sha256: String,
    pub redistribution: bool,
    pub commercial_use: bool,
    /// Where the licence was read, and on which date.
    pub checked_source: String,
    pub checked_on: String,
}

#[derive(Deserialize)]
struct Manifest {
    model: Vec<ModelEntry>,
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The attribution text of an entry that may be downloaded and offered, else why it may not.
pub fn check(entry: &ModelEntry) -> Result<&str, String> {
    let refuse = |why: &str| Err(format!("{}: {why}", entry.id));
    if !ALLOWED_LICENSES.contains(&entry.license.as_str()) {
        return refuse("its licence is not on the allow list");
    }
    if !entry.commercial_use {
        return refuse("it may not be used commercially");
    }
    if !is_hex(&entry.sha256, 64) {
        return refuse("it has no SHA-256 checksum");
    }
    if !is_hex(&entry.version, 40)
        || !entry.source_url.starts_with("https://")
        || !entry.source_url.contains(&entry.version)
    {
        return refuse("its source is not an https URL at a pinned revision");
    }
    if entry.attribution.trim().is_empty() || entry.checked_source.is_empty() {
        return refuse("it has no attribution or checked source");
    }
    Ok(&entry.attribution)
}

/// The entries of the shipped manifest.
pub fn manifest() -> Result<Vec<ModelEntry>, String> {
    parse(MANIFEST)
}

fn parse(text: &str) -> Result<Vec<ModelEntry>, String> {
    toml::from_str::<Manifest>(text)
        .map(|manifest| manifest.model)
        .map_err(|error| format!("the voice manifest does not parse: {error}"))
}

/// Every id of `catalogue` must have exactly one entry, and every entry must pass [`check`].
pub fn check_catalogue(catalogue: &[&str], entries: &[ModelEntry]) -> Result<(), String> {
    for id in catalogue {
        if entries.iter().filter(|entry| entry.id == *id).count() != 1 {
            return Err(format!("{id}: the manifest has no single entry for it"));
        }
    }
    for entry in entries {
        check(entry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> ModelEntry {
        manifest().expect("parses").remove(0)
    }

    #[test]
    fn the_shipped_catalogue_passes_and_returns_attribution() {
        let entries = manifest().expect("parses");
        check_catalogue(CATALOGUE, &entries).expect("every entry passes");
        assert_eq!(entries.len(), CATALOGUE.len());
        assert!(!check(&entries[0]).expect("passes").is_empty());
    }

    #[test]
    fn a_catalogue_voice_without_an_entry_fails() {
        let entries = manifest().expect("parses");
        let error = check_catalogue(&["kokoro-nobody"], &entries).unwrap_err();
        assert!(error.contains("kokoro-nobody"), "{error}");
    }

    #[test]
    fn a_licence_outside_the_allow_list_fails() {
        for license in ["GPL-3.0-only", "CC-BY-NC-4.0", "CC-BY-ND-4.0", "mit", ""] {
            let entry = ModelEntry {
                license: license.to_owned(),
                ..good()
            };
            assert!(check(&entry).is_err(), "{license}");
        }
        let entry = ModelEntry {
            commercial_use: false,
            ..good()
        };
        assert!(check(&entry).is_err());
    }

    #[test]
    fn a_missing_checksum_or_unpinned_source_fails() {
        for sha256 in ["", "abc"] {
            let entry = ModelEntry {
                sha256: sha256.to_owned(),
                ..good()
            };
            assert!(check(&entry).is_err(), "{sha256}");
        }
        let entry = ModelEntry {
            version: "main".to_owned(),
            ..good()
        };
        assert!(check(&entry).is_err());
        assert!(parse("[[model]]\nid = \"x\"\n").is_err());
    }

    #[test]
    fn the_allow_list_is_exactly_the_decided_one() {
        assert_eq!(
            ALLOWED_LICENSES.join(" "),
            "Apache-2.0 MIT BSD-2-Clause BSD-3-Clause ISC CC0-1.0 CC-BY-4.0"
        );
    }
}
