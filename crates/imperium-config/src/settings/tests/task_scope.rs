use super::super::*;

#[test]
fn task_scope_sizes_default_to_the_engine_constants() {
    let harness = HarnessSettings::default();
    assert_eq!(harness.task_scope, HarnessMode::On);
    assert_eq!(harness.task_scope_summary_tokens, 300);
    assert_eq!(harness.task_scope_min_tokens, 1_500);
    assert_eq!(harness.task_scope_store_bytes(), 512 * MIB);
    assert_eq!(harness.task_scope_per_scope_bytes(), 64 * MIB);
}

#[test]
fn a_file_without_the_new_keys_loads_with_their_defaults() {
    let harness: HarnessSettings = toml::from_str(
        "task_scope = \"auto\"
clarify = \"off\"
unknown_key = 1",
    )
    .unwrap();
    assert_eq!(harness.task_scope, HarnessMode::Auto);
    assert_eq!(harness.clarify, HarnessMode::Off);
    assert_eq!(harness.task_scope_summary_tokens, 300);
    assert_eq!(harness.task_scope_store_mib, 512);
}

#[test]
fn the_sizes_round_trip_and_a_scope_never_outgrows_the_store() {
    let harness: HarnessSettings = toml::from_str(
        "task_scope_summary_tokens = 150
task_scope_min_tokens = 800
         task_scope_store_mib = 32
task_scope_max_mib = 128",
    )
    .unwrap();
    assert_eq!(harness.task_scope_summary_tokens, 150);
    assert_eq!(harness.task_scope_min_tokens, 800);
    assert_eq!(harness.task_scope_per_scope_bytes(), 32 * MIB);
    let again: HarnessSettings = toml::from_str(&toml::to_string(&harness).unwrap()).unwrap();
    assert_eq!(again, harness);
}

#[test]
fn an_agent_may_only_narrow_what_task_scopes_let_leave() {
    use serde_json::json;
    let mut harness = HarnessSettings {
        task_scope: HarnessMode::Auto,
        ..HarnessSettings::default()
    };
    assert!(harness.narrows("harness.task_scope", &json!("off")));
    assert!(harness.narrows("harness.task_scope", &json!("auto")));
    assert!(!harness.narrows("harness.task_scope", &json!("on")));
    assert!(!harness.narrows("harness.task_scope", &json!(true)));
    // Unset is the default, `on`: more than `auto`, so only a user who has `on` allows it.
    assert!(!harness.narrows("harness.task_scope", &json!(null)));
    harness.task_scope = HarnessMode::On;
    assert!(harness.narrows("harness.task_scope", &json!(null)));
    harness.task_scope = HarnessMode::Off;
    assert!(!harness.narrows("harness.task_scope", &json!(null)));
    assert!(!harness.narrows("harness.task_scope", &json!("auto")));
    assert!(harness.narrows("harness.task_scope_summary_tokens", &json!(100)));
    assert!(!harness.narrows("harness.task_scope_summary_tokens", &json!(301)));
    assert!(harness.narrows("harness.task_scope_store_mib", &json!(512)));
    assert!(!harness.narrows("harness.task_scope_store_mib", &json!(513)));
    assert!(!harness.narrows("harness.task_scope_max_mib", &json!(65)));
    assert!(harness.narrows("harness.task_scope_min_tokens", &json!(3000)));
    assert!(!harness.narrows("harness.task_scope_min_tokens", &json!(100)));
    assert!(!harness.narrows("harness.task_scope_min_tokens", &json!("x")));
    assert!(!harness.narrows("harness.clarify", &json!("off")));
}
