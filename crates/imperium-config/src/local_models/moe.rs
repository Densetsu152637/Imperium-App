//! The settings of a mixture-of-experts model: where its experts go, and what gives way for its
//! KV pool.

use serde::{Deserialize, Serialize};

/// What gives way when a mixture-of-experts model's KV pool and its experts compete for the
/// GPU's memory (`moe_context_policy`). Every expert layer left in RAM is CPU work on each
/// token, so a larger pool is paid for in speed. Dense models ignore it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoeContextPolicy {
    /// The context ceiling stops where the next token of context would move another expert
    /// layer to RAM, beyond the split at the working context: decode speed first.
    Speed,
    /// The ceiling grows as far as all layers stay on the GPU, spilling experts to RAM to make
    /// room: context first. The default until a measured run shows `speed` better.
    #[default]
    Context,
    /// The ceiling of `Context`, but only a part of it reserved: the pool follows what the calls
    /// really take and the rest of the GPU goes to experts. The model restarts with a larger pool
    /// when a call needs one, and with a smaller one while idle.
    Balanced,
}

impl std::fmt::Display for MoeContextPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MoeContextPolicy::Speed => "speed",
            MoeContextPolicy::Context => "context",
            MoeContextPolicy::Balanced => "balanced",
        })
    }
}

/// How many layers of a mixture-of-experts model keep their expert tensors in system RAM
/// (llama.cpp's `--n-cpu-moe`, counted from the first layer): `auto` (the default: the
/// scheduler's planner keeps the fewest there that let the rest and the KV pool fit the GPU,
/// and moves them as the pool and free memory change), `off` (none), or a fixed number.
/// Written as `"auto"`, `"off"` or an integer (0 is `off`). Dense models ignore it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CpuMoeLayers {
    Off,
    #[default]
    Auto,
    Layers(u32),
}

impl CpuMoeLayers {
    /// Reads `off`, `auto` or a whole number of layers.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("off") {
            return Ok(CpuMoeLayers::Off);
        }
        if text.eq_ignore_ascii_case("auto") {
            return Ok(CpuMoeLayers::Auto);
        }
        text.parse::<u32>().map(CpuMoeLayers::from).map_err(|_| {
            format!("cpu_moe_layers must be \"off\", \"auto\" or a number of layers, not {text:?}")
        })
    }
}

impl From<u32> for CpuMoeLayers {
    fn from(layers: u32) -> Self {
        if layers == 0 {
            CpuMoeLayers::Off
        } else {
            CpuMoeLayers::Layers(layers)
        }
    }
}

impl std::fmt::Display for CpuMoeLayers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CpuMoeLayers::Off => f.write_str("off"),
            CpuMoeLayers::Auto => f.write_str("auto"),
            CpuMoeLayers::Layers(layers) => write!(f, "{layers}"),
        }
    }
}

impl Serialize for CpuMoeLayers {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            CpuMoeLayers::Off => serializer.serialize_str("off"),
            CpuMoeLayers::Auto => serializer.serialize_str("auto"),
            CpuMoeLayers::Layers(layers) => serializer.serialize_u32(*layers),
        }
    }
}

impl<'de> Deserialize<'de> for CpuMoeLayers {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = CpuMoeLayers;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"off\", \"auto\" or a number of layers")
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<CpuMoeLayers, E> {
                u32::try_from(value)
                    .map(CpuMoeLayers::from)
                    .map_err(|_| E::custom("cpu_moe_layers is too large"))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<CpuMoeLayers, E> {
                u64::try_from(value)
                    .map_err(|_| E::custom("cpu_moe_layers cannot be negative"))
                    .and_then(|value| self.visit_u64(value))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<CpuMoeLayers, E> {
                CpuMoeLayers::parse(value).map_err(E::custom)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// The expert offload a model's `extra_args` set themselves, the last one counting:
/// `--n-cpu-moe N` / `-ncmoe N` (also written `=N`) as that many layers, `--cpu-moe` / `-cmoe`
/// as every layer. `None` when they set none, or the count does not read.
pub(super) fn user_cpu_moe(args: &[String]) -> Option<CpuMoeLayers> {
    let mut found = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_string())),
            None => (arg.as_str(), None),
        };
        match flag {
            "--n-cpu-moe" | "-ncmoe" => {
                let value = inline.or_else(|| args.next().cloned());
                if let Some(layers) = value.and_then(|value| value.trim().parse::<u32>().ok()) {
                    found = Some(CpuMoeLayers::from(layers));
                }
            }
            "--cpu-moe" | "-cmoe" => found = Some(CpuMoeLayers::Layers(u32::MAX)),
            _ => {}
        }
    }
    found
}
