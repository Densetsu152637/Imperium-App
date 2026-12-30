use super::*;
use crate::tuning::{TunedSettings, UserSet};

fn profile() -> TunedSettings {
    TunedSettings {
        cpu_moe_layers: 0,
        threads: 6,
        batch_size: 0,
        ubatch_size: 0,
        flash_attn: true,
        cache_type: "f16".into(),
        context: 2048,
        mmap: false,
        draft: None,
        held: UserSet::default(),
    }
}

#[tokio::test]
async fn the_switch_turns_the_use_of_tuned_profiles_off() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let plain = supervisor.launch("a");
    supervisor.set_tuned_profiles(HashMap::from([("a".to_string(), profile())]));
    let tuned = supervisor.launch("a");
    let inventory = supervisor.inventory();
    let row = inventory.rows().find(|row| row.model.id == "a").unwrap();
    assert_eq!(row.launch, tuned);
    assert_eq!(row.estimate, supervisor.estimate(row.model));
    assert!(tuned.extra_args.iter().any(|arg| arg == "--threads"));
    assert!(tuned.extra_args.iter().any(|arg| arg == "--no-mmap"));

    supervisor.set_use_tuned_profiles(false);
    assert_eq!(supervisor.launch("a"), plain);
    // A running tuning trial is not a use of a profile.
    supervisor.begin_tuning_trial("a", Some(profile()));
    assert!(
        supervisor
            .launch("a")
            .extra_args
            .iter()
            .any(|arg| arg == "--threads")
    );
    supervisor.end_tuning_trial("a");
    assert_eq!(supervisor.launch("a"), plain);

    supervisor.set_use_tuned_profiles(true);
    assert_eq!(supervisor.launch("a"), tuned);
    // A search starts from the launch without the profile, and can load it that way.
    assert_eq!(supervisor.untuned_launch("a"), plain);
    supervisor.begin_tuning_trial("a", None);
    assert_eq!(supervisor.launch("a"), plain);
}
