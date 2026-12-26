//! Local model and table-row settings between the protocol, the configuration and the app file.

use imperium_config::{ContextLimit, LocalModelSettings, ModelLaunch, NO_CONTEXT_LIMIT};
use imperium_protocol::methods::{
    CpuMoeLayers, CpuMoeMode, LocalLaunchEffective, LocalLaunchSettings, MoeContextPolicy,
    TableModelSettings,
};
use toml::{Table, Value};

fn integer(value: u32) -> Value {
    Value::Integer(i64::from(value))
}

/// A list of texts as the file holds it.
pub(super) fn strings(values: &[String]) -> Value {
    Value::Array(values.iter().cloned().map(Value::String).collect())
}

/// The keys the app file holds for a local model's saved settings.
pub(super) fn local_table(settings: &LocalLaunchSettings) -> Table {
    let mut table = Table::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            table.insert(key.to_string(), value);
        }
    };
    put("alias", settings.alias.clone().map(Value::String));
    put("card", settings.card.clone().map(Value::String));
    if settings.context_auto {
        put("context", Some(Value::String("auto".into())));
    } else {
        put("context", settings.context.map(integer));
    }
    put("pool_tokens", settings.pool_tokens.map(integer));
    put("slots", settings.slots.map(integer));
    put(
        "cache_type_k",
        settings.cache_type_k.clone().map(Value::String),
    );
    put(
        "cache_type_v",
        settings.cache_type_v.clone().map(Value::String),
    );
    put("flash_attn", settings.flash_attn.clone().map(Value::String));
    put("max_gpu_layers", settings.max_gpu_layers.map(integer));
    put(
        "cpu_moe_layers",
        settings
            .cpu_moe_layers
            .map(|layers| match from_wire(layers) {
                imperium_config::CpuMoeLayers::Layers(layers) => integer(layers),
                other => Value::String(other.to_string()),
            }),
    );
    put(
        "moe_context_policy",
        settings
            .moe_context_policy
            .map(|policy| Value::String(policy_from_wire(policy).to_string())),
    );
    put(
        "max_wait_s",
        settings
            .max_wait_s
            .map(|value| Value::Integer(i64::try_from(value).unwrap_or(i64::MAX))),
    );
    put("max_output_tokens", settings.max_output_tokens.map(integer));
    put("extra_args", settings.extra_args.as_deref().map(strings));
    put(
        "draft_model",
        settings.draft_model.clone().map(Value::String),
    );
    put("draft_max", settings.draft_max.map(integer));
    put("draft_min", settings.draft_min.map(integer));
    put("draft_gpu_layers", settings.draft_gpu_layers.map(integer));
    table
}

/// The keys the app file holds for a model-table row's saved settings.
pub(super) fn table_table(settings: &TableModelSettings) -> Table {
    let mut table = Table::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            table.insert(key.to_string(), value);
        }
    };
    put("alias", settings.alias.clone().map(Value::String));
    put("card", settings.card.clone().map(Value::String));
    put("enabled", settings.enabled.map(Value::Boolean));
    put("tier", settings.tier.clone().map(Value::String));
    put("tags", settings.tags.as_deref().map(strings));
    put("context_window", settings.context_window.map(integer));
    put(
        "input_usd_per_mtok",
        settings.input_usd_per_mtok.map(Value::Float),
    );
    put(
        "output_usd_per_mtok",
        settings.output_usd_per_mtok.map(Value::Float),
    );
    table
}

/// The settings the protocol's value stands for.
pub(super) fn to_local(settings: &LocalLaunchSettings) -> LocalModelSettings {
    LocalModelSettings {
        alias: settings.alias.clone(),
        card: settings.card.clone(),
        context: if settings.context_auto {
            Some(ContextLimit::Auto)
        } else {
            settings.context.map(ContextLimit::Tokens)
        },
        pool_tokens: settings.pool_tokens,
        slots: settings.slots,
        cache_type_k: settings.cache_type_k.clone(),
        cache_type_v: settings.cache_type_v.clone(),
        flash_attn: settings.flash_attn.clone(),
        max_gpu_layers: settings.max_gpu_layers,
        cpu_moe_layers: settings.cpu_moe_layers.map(from_wire),
        moe_context_policy: settings.moe_context_policy.map(policy_from_wire),
        max_wait_s: settings.max_wait_s,
        max_output_tokens: settings.max_output_tokens,
        extra_args: settings.extra_args.clone(),
        // Set in the config file only; the app's dialog leaves it alone.
        reasoning: None,
        draft_model: settings.draft_model.clone(),
        draft_max: settings.draft_max,
        draft_min: settings.draft_min,
        draft_gpu_layers: settings.draft_gpu_layers,
    }
}

/// The settings as the protocol writes them.
pub(super) fn from_local(settings: LocalModelSettings) -> LocalLaunchSettings {
    LocalLaunchSettings {
        alias: settings.alias,
        card: settings.card,
        context: settings.context.and_then(ContextLimit::tokens),
        context_auto: settings.context == Some(ContextLimit::Auto),
        pool_tokens: settings.pool_tokens,
        slots: settings.slots,
        cache_type_k: settings.cache_type_k,
        cache_type_v: settings.cache_type_v,
        flash_attn: settings.flash_attn,
        max_gpu_layers: settings.max_gpu_layers,
        cpu_moe_layers: settings.cpu_moe_layers.map(to_wire),
        moe_context_policy: settings.moe_context_policy.map(policy_to_wire),
        max_wait_s: settings.max_wait_s,
        max_output_tokens: settings.max_output_tokens,
        extra_args: settings.extra_args,
        draft_model: settings.draft_model,
        draft_max: settings.draft_max,
        draft_min: settings.draft_min,
        draft_gpu_layers: settings.draft_gpu_layers,
    }
}

/// The setting as the protocol writes it.
fn to_wire(layers: imperium_config::CpuMoeLayers) -> CpuMoeLayers {
    match layers {
        imperium_config::CpuMoeLayers::Off => CpuMoeLayers::Mode(CpuMoeMode::Off),
        imperium_config::CpuMoeLayers::Auto => CpuMoeLayers::Mode(CpuMoeMode::Auto),
        imperium_config::CpuMoeLayers::Layers(layers) => CpuMoeLayers::Layers(layers),
    }
}

/// The setting the protocol's value names (a number 0 is `off`).
fn from_wire(layers: CpuMoeLayers) -> imperium_config::CpuMoeLayers {
    match layers {
        CpuMoeLayers::Mode(CpuMoeMode::Off) => imperium_config::CpuMoeLayers::Off,
        CpuMoeLayers::Mode(CpuMoeMode::Auto) => imperium_config::CpuMoeLayers::Auto,
        CpuMoeLayers::Layers(layers) => imperium_config::CpuMoeLayers::from(layers),
    }
}

fn policy_from_wire(policy: MoeContextPolicy) -> imperium_config::MoeContextPolicy {
    match policy {
        MoeContextPolicy::Speed => imperium_config::MoeContextPolicy::Speed,
        MoeContextPolicy::Context => imperium_config::MoeContextPolicy::Context,
        MoeContextPolicy::Balanced => imperium_config::MoeContextPolicy::Balanced,
    }
}

fn policy_to_wire(policy: imperium_config::MoeContextPolicy) -> MoeContextPolicy {
    match policy {
        imperium_config::MoeContextPolicy::Speed => MoeContextPolicy::Speed,
        imperium_config::MoeContextPolicy::Context => MoeContextPolicy::Context,
        imperium_config::MoeContextPolicy::Balanced => MoeContextPolicy::Balanced,
    }
}

/// The launch settings in effect, as the protocol writes them.
pub(super) fn effective(launch: &ModelLaunch) -> LocalLaunchEffective {
    LocalLaunchEffective {
        // Unsized `auto` (the defaults) has no number of its own.
        context: if launch.context == NO_CONTEXT_LIMIT {
            0
        } else {
            launch.context
        },
        context_auto: launch.context_auto,
        pool_tokens: launch.pool_tokens,
        pool_max: launch.pool_max.max(launch.pool_tokens),
        pool_fixed: launch.pool_fixed,
        pool_start_auto: launch.pool_start_auto,
        pool_clamped: launch.pool_clamped,
        slots: launch.slots,
        cache_type_k: launch.cache_type_k.clone(),
        cache_type_v: launch.cache_type_v.clone(),
        flash_attn: launch.flash_attn.clone(),
        max_gpu_layers: launch.max_gpu_layers,
        cpu_moe_layers: Some(to_wire(launch.cpu_moe_layers)),
        moe_context_policy: Some(policy_to_wire(launch.moe_context_policy)),
        max_wait_s: launch.max_wait_s,
        max_output_tokens: launch.max_output_tokens,
        extra_args: launch.extra_args.clone(),
        draft_model: launch.draft.as_ref().map(|draft| draft.model.clone()),
        draft_max: launch.draft.as_ref().and_then(|draft| draft.max),
        draft_min: launch.draft.as_ref().and_then(|draft| draft.min),
        draft_gpu_layers: launch.draft.as_ref().and_then(|draft| draft.gpu_layers),
    }
}
