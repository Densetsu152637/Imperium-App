use super::*;
use std::path::PathBuf;

#[test]
fn unknown_keys_bad_values_and_unlisted_voices_are_refused() {
    assert!(parse("archetype = \"sage\"").is_ok());
    for bad in [
        "",
        "archetype = \"celebrity\"",
        "archetype = \"sage\"\nreference_audio = \"me.wav\"",
        "archetype = \"sage\"\nname = \"Somebody\"",
        "archetype = \"sage\"\nrate = 4.0",
        "archetype = \"sage\"\npitch = 0.1",
        "archetype = \"sage\"\ntimbre = \"like my boss\"",
        "archetype = \"sage\"\n[base.clone]\nvoice = \"x\"",
        "archetype = \"sage\"\n[base.kokoro]\nvoice = \"not_listed\"",
        "archetype = \"sage\"\n[base.piper]\nvoice = \"not_listed\"",
        "archetype = \"sage\"\n[[fx]]\nstage = \"echo\"",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    // The operating system's voice names are the computer's own.
    assert!(parse("archetype = \"sage\"\n[base.os]\nvoice = \"Any Voice\"").is_ok());
}

#[test]
fn every_built_in_profile_loads_and_luxion_is_synthetic() {
    for (id, text) in BUILT_IN {
        assert!(parse(text).is_ok(), "{id}: {:?}", parse(text));
    }
    let luxion = find(&Sources::default(), "luxion").unwrap();
    assert_eq!(luxion.archetype, Archetype::SyntheticAi);
    assert!(!luxion.fx.is_empty());
    assert!(find(&Sources::default(), "none").is_none());
    assert!(find(&Sources::default(), "somebody_else").is_none());
}

#[test]
fn a_folders_profile_wins_and_a_broken_or_oversized_one_gives_none() {
    let config = tempfile::tempdir().unwrap();
    let folder = config.path().join("personalities");
    std::fs::create_dir_all(&folder).unwrap();
    let sources = Sources {
        config_dir: Some(config.path().to_path_buf()),
        ..Sources::default()
    };
    let file = folder.join("luxion.voice.toml");
    std::fs::write(&file, "archetype = \"cool\"").unwrap();
    assert_eq!(find(&sources, "luxion").unwrap().archetype, Archetype::Cool);
    std::fs::write(&file, "archetype = ").unwrap();
    assert!(find(&sources, "luxion").is_none());
    let long = format!("archetype = \"cool\"\n#{}", "x".repeat(17 * 1024));
    std::fs::write(&file, long).unwrap();
    assert!(find(&sources, "luxion").is_none());
}

/// Every id the built-in personalities have is in the table of `voices/README.md`, with a
/// profile or `none`, and no shipped text names a real person or a voice actor.
#[test]
fn the_shipped_table_is_complete_and_names_nobody() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let readme = std::fs::read_to_string(root.join("voices/README.md")).unwrap();
    let personalities = root.join("../../policy/imperium-doctrine/personalities");
    for entry in std::fs::read_dir(personalities).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let Some(id) = name.strip_suffix(".md") else {
            continue;
        };
        if ["README", "catalogue", "voice"].contains(&id) {
            continue;
        }
        let row = readme
            .lines()
            .find(|line| line.starts_with(&format!("| `{id}` |")))
            .unwrap_or_else(|| panic!("{id} has no row in voices/README.md"));
        let shipped = BUILT_IN.iter().any(|(name, _)| *name == id);
        assert_eq!(!row.contains("| none |"), shipped, "{row}");
    }

    let list = include_str!("../voices/deny-names.txt");
    let denied: Vec<String> = list
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with(['#', '!']))
        .map(str::to_lowercase)
        .collect();
    let names_one = |text: &str| {
        let text = text.to_lowercase();
        denied.iter().any(|name| text.contains(name))
    };
    assert!(!names_one(&readme));
    for (id, text) in BUILT_IN {
        assert!(!names_one(text), "{id}");
    }
    let negatives: Vec<&str> = list.lines().filter_map(|l| l.strip_prefix('!')).collect();
    assert!(!negatives.is_empty());
    for text in negatives {
        assert!(names_one(text), "the lint missed: {text}");
    }
}
