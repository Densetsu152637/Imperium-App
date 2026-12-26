//! The pool ceiling of a mixture-of-experts model through [`Supervisor::sized`], by policy.

use super::*;
use crate::moe_fit::MOE_MIN_CONTEXT;
use imperium_config::{ContextLimit, MoeContextPolicy};

/// Qwen3-Coder-30B-A3B Q4_K_M: 48 layers, 17.0 GB of experts, 4 KV heads of 128.
fn moe_model() -> LocalModel {
    LocalModel {
        id: "main".into(),
        path: PathBuf::from("main.gguf"),
        parts: 1,
        size_bytes: 17_700_000_000,
        info: GgufInfo {
            block_count: Some(48),
            embedding_length: Some(2048),
            head_count: Some(32),
            head_count_kv: Some(4),
            key_length: Some(128),
            value_length: Some(128),
            context_length: Some(262_144),
            expert_layer_bytes: vec![354_000_000; 48],
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::Gguf,
    }
}

fn card(vram_gib: u64) -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: vram_gib * GIB,
            vram_free_bytes: vram_gib * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 64 * GIB,
        ..hardware()
    }
}

/// The launch `main` gets on a card of `vram_gib` GiB under the model's own `own` settings.
fn launch_of(model: LocalModel, vram_gib: u64, own: LocalModelSettings) -> ModelLaunch {
    let mut settings = settings();
    settings.context = ContextLimit::Auto;
    settings.models.insert("main".into(), own);
    Supervisor::start(
        vec![model],
        settings,
        Runtimes::default(),
        &card(vram_gib),
        Arc::new(FakeLauncher::default()),
    )
    .launch("main")
}

fn with(policy: MoeContextPolicy) -> LocalModelSettings {
    LocalModelSettings {
        moe_context_policy: Some(policy),
        ..LocalModelSettings::default()
    }
}

#[test]
fn balanced_is_the_default_and_keeps_the_larger_ceiling() {
    let default = launch_of(moe_model(), 15, LocalModelSettings::default());
    let context = launch_of(moe_model(), 15, with(MoeContextPolicy::Context));
    assert_eq!(default.moe_context_policy, MoeContextPolicy::Balanced);
    assert_eq!(
        (default.context, default.pool_max),
        (context.context, context.pool_max)
    );
    assert!(default.pool_max > 100_000, "{}", default.pool_max);
}

#[test]
fn speed_cuts_the_ceiling_but_not_below_the_floor() {
    let context = launch_of(moe_model(), 15, with(MoeContextPolicy::Context));
    let speed = launch_of(moe_model(), 15, with(MoeContextPolicy::Speed));
    assert!(speed.pool_max < context.pool_max, "{speed:?}");
    assert!(speed.pool_max >= MOE_MIN_CONTEXT, "{}", speed.pool_max);
}

#[test]
fn an_explicit_context_or_fixed_pool_beats_the_policy() {
    let context_wins = |own: LocalModelSettings| {
        let speed = LocalModelSettings {
            moe_context_policy: Some(MoeContextPolicy::Speed),
            ..own.clone()
        };
        let plain = LocalModelSettings {
            moe_context_policy: Some(MoeContextPolicy::Context),
            ..own
        };
        let (speed, plain) = (
            launch_of(moe_model(), 15, speed),
            launch_of(moe_model(), 15, plain),
        );
        assert_eq!(
            (speed.pool_max, speed.context),
            (plain.pool_max, plain.context)
        );
        assert!(!speed.pool_clamped);
        speed
    };
    let explicit = context_wins(LocalModelSettings {
        context: Some(ContextLimit::Tokens(131_072)),
        ..LocalModelSettings::default()
    });
    assert!(explicit.context > 100_000, "{}", explicit.context);
    let fixed = context_wins(LocalModelSettings {
        pool_tokens: Some(120_000),
        ..LocalModelSettings::default()
    });
    assert!(fixed.pool_tokens > 100_000, "{}", fixed.pool_tokens);
}

#[test]
fn on_a_small_card_speed_gives_what_context_gives() {
    // 4 GiB free: the 65,536-token floor does not fit whole, so nothing is held back.
    let speed = launch_of(moe_model(), 4, with(MoeContextPolicy::Speed));
    let context = launch_of(moe_model(), 4, with(MoeContextPolicy::Context));
    assert_eq!(speed.pool_max, context.pool_max);
}

#[test]
fn a_dense_model_ignores_the_policy() {
    let dense = |policy| launch_of(model("main", 6), 15, with(policy));
    assert_eq!(
        dense(MoeContextPolicy::Speed).pool_max,
        dense(MoeContextPolicy::Context).pool_max
    );
}
