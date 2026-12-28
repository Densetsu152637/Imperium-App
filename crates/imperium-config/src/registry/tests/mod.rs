use super::*;

fn home() -> (tempfile::TempDir, Paths) {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    (home, paths)
}

fn entry(paths: &Paths, key: &str, env: &[(&str, &str)]) -> SettingState {
    let config = load(paths, None, owned(env)).unwrap();
    describe_key(&config, key).unwrap()
}

fn owned(env: &[(&str, &str)]) -> Vec<(String, String)> {
    env.iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

mod cursus_migration;
mod describe;
mod environment;
mod legacy_worktree;
mod migration;
mod set;
mod sync;

#[test]
fn either_name_of_the_profile_keys_writes_the_new_one() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    for (key, value) in [("harness.select", "consul"), ("profile.select", "native")] {
        let state = set_user_setting(&paths, key, &serde_json::Value::from(value), []).unwrap();
        assert_eq!(state.value, value);
    }
    let written = std::fs::read_to_string(paths.user_config_file()).unwrap();
    assert!(written.contains("[profile]"), "{written}");
    assert!(!written.contains("consul"), "{written}");
}
