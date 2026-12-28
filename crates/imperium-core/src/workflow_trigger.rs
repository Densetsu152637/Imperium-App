//! The swarm trigger in the daemon: which pack's words are read, what a match offers, and the
//! tier it presets. Only [`crate::rpc`] calls it, with a message a person typed.

use std::path::{Path, PathBuf};

use imperium_config::{WorkflowSettings, WorkflowTriggers};
use imperium_workflow::trigger::{Lexicon, TRIGGERS_PATH, Trigger};
use imperium_workflow::update::PackStore;
use serde_json::{Value, json};

/// The largest `triggers.json` that is read.
const MAX_BYTES: u64 = 64 * 1024;

/// What `text` asks for. The words come from a pack the user pinned, else from the bundled one:
/// never from a listed or project folder, so repository content defines no trigger.
pub(crate) fn detect(
    settings: &WorkflowSettings,
    data_dir: &Path,
    bundled: Option<PathBuf>,
    text: &str,
) -> Option<Trigger> {
    if !settings.enabled || settings.triggers == WorkflowTriggers::Off {
        return None;
    }
    let pinned = PackStore::new(data_dir).pinned();
    let lexicon = pinned
        .packs
        .into_iter()
        .map(|pack| pack.dir)
        .chain(bundled.filter(|_| settings.default_pack))
        .find_map(|root| read(&root.join(TRIGGERS_PATH)))?;
    lexicon.detect(text)
}

fn read(path: &Path) -> Option<Lexicon> {
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    Lexicon::parse(&std::fs::read_to_string(path).ok()?).ok()
}

/// The question a borderline match asks before anything runs.
pub(crate) fn question(tier: u8) -> String {
    format!("Run this as a workflow swarm (tier {tier})?")
}

/// The run's arguments with the matched tier preset: the user's words decide it, not the model.
pub(crate) fn with_tier(args: Value, tier: u8) -> Value {
    match args {
        Value::Object(mut map) => {
            map.insert("tier".into(), json!(tier));
            Value::Object(map)
        }
        _ => json!({ "tier": tier }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled() -> Option<PathBuf> {
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine"))
    }

    #[test]
    fn a_setting_turns_matching_off() {
        let data = tempfile::tempdir().unwrap();
        let on = WorkflowSettings::default();
        assert!(detect(&on, data.path(), bundled(), "swarm this").is_some());
        let off = WorkflowSettings {
            triggers: WorkflowTriggers::Off,
            ..WorkflowSettings::default()
        };
        assert_eq!(detect(&off, data.path(), bundled(), "swarm this"), None);
        let disabled = WorkflowSettings {
            enabled: false,
            ..WorkflowSettings::default()
        };
        assert_eq!(
            detect(&disabled, data.path(), bundled(), "swarm this"),
            None
        );
    }

    #[test]
    fn a_project_or_listed_pack_defines_no_trigger() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        std::fs::create_dir(project.path().join("orchestrations")).unwrap();
        std::fs::write(
            project.path().join(TRIGGERS_PATH),
            r#"{"tiers":{"3":["hello"]}}"#,
        )
        .unwrap();
        let settings = WorkflowSettings {
            packs: vec![project.path().to_path_buf()],
            ..WorkflowSettings::default()
        };
        assert_eq!(detect(&settings, data.path(), bundled(), "hello"), None);
        assert!(detect(&settings, data.path(), bundled(), "swarm this").is_some());
    }

    #[test]
    fn the_tier_is_preset_over_the_models() {
        assert_eq!(
            with_tier(json!({"tier": 3, "a": 1}), 1),
            json!({"tier": 1, "a": 1})
        );
        assert_eq!(with_tier(Value::Null, 2), json!({"tier": 2}));
    }
}
