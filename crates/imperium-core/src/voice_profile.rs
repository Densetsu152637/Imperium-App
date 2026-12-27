//! Personality voice profiles, `<id>.voice.toml` (docs/25-voice.md#personality-voices).
//!
//! A profile is data only: a voice id per engine, a rate, a pitch and built-in effects. It has no
//! field for a recording or a person's name, and unknown keys are refused. A pack's profile is
//! untrusted text: the most it can do is pick another offered voice.

use imperium_workflow::personality::{Sources, is_off};
use serde::Deserialize;

use crate::voice_fx::{self, Stage};

/// The profiles that come with the app, used when no folder has one for the id.
const BUILT_IN: &[(&str, &str)] = &[
    ("c_3po", include_str!("../voices/c_3po.voice.toml")),
    ("gandalf", include_str!("../voices/gandalf.voice.toml")),
    ("glados", include_str!("../voices/glados.voice.toml")),
    ("luxion", include_str!("../voices/luxion.voice.toml")),
    (
        "marcus_aurelius",
        include_str!("../voices/marcus_aurelius.voice.toml"),
    ),
    (
        "sherlock_holmes",
        include_str!("../voices/sherlock_holmes.voice.toml"),
    ),
    ("yoda", include_str!("../voices/yoda.voice.toml")),
];

/// What a profile's character is like, for people reading the list.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Archetype {
    Narrator,
    Mentor,
    Stoic,
    Sage,
    SyntheticAi,
    Trickster,
    Warrior,
    Cheerful,
    Cool,
    Noble,
    Energetic,
    Gentle,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Timbre {
    Neutral,
    Warm,
    Bright,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BaseVoice {
    pub(crate) voice: String,
}

/// The voice to use with each engine. Operating-system voice names vary by computer, so they are
/// not checked; the others must be in the licence manifest.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Base {
    pub(crate) kokoro: Option<BaseVoice>,
    pub(crate) piper: Option<BaseVoice>,
    pub(crate) os: Option<BaseVoice>,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    pub(crate) archetype: Archetype,
    #[serde(default)]
    pub(crate) base: Base,
    #[serde(default = "one")]
    pub(crate) rate: f64,
    /// Applies to operating-system voices only.
    #[serde(default = "one")]
    pub(crate) pitch: f64,
    pub(crate) timbre: Option<Timbre>,
    #[serde(default)]
    pub(crate) fx: Vec<Stage>,
}

pub(crate) fn parse(text: &str) -> Result<Profile, String> {
    let profile: Profile = toml::from_str(text).map_err(|error| error.message().to_string())?;
    if !(0.5..=2.0).contains(&profile.rate) {
        return Err("rate must be from 0.5 to 2".into());
    }
    if !(0.5..=1.5).contains(&profile.pitch) {
        return Err("pitch must be from 0.5 to 1.5".into());
    }
    voice_fx::check(&profile.fx)?;
    let manifest = imperium_media::licenses::manifest().map_err(|error| error.to_string())?;
    for (engine, base) in [
        ("kokoro", &profile.base.kokoro),
        ("piper", &profile.base.piper),
    ] {
        if let Some(base) = base {
            let id = format!("{engine}-{}", base.voice);
            if !manifest.iter().any(|e| e.kind == "voice" && e.id == id) {
                return Err(format!("the {engine} voice is not in the licence manifest"));
            }
        }
    }
    Ok(profile)
}

/// The profile of personality `id`: from the first personality folder that has one, else the
/// app's own. A file that cannot be used gives no profile, with a warning, and nothing below it
/// is used in its place.
pub(crate) fn find(sources: &Sources, id: &str) -> Option<Profile> {
    if is_off(id) {
        return None;
    }
    let text = match sources.voice_file(id) {
        Some(Ok(text)) => text,
        Some(Err(why)) => {
            tracing::warn!(personality = %id, "the voice profile is ignored: {why}");
            return None;
        }
        None => BUILT_IN
            .iter()
            .find(|(name, _)| *name == id)
            .map(|(_, text)| (*text).to_string())?,
    };
    parse(&text)
        .inspect_err(|why| tracing::warn!(personality = %id, "the voice profile is ignored: {why}"))
        .ok()
}

#[cfg(test)]
#[path = "voice_profile_tests.rs"]
mod tests;
