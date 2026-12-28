//! Downloads and checks the user asks for: lookup packs, the media sidecar and model checks (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

method!(
    /// `lookup.packs`: the reference packs and what is installed.
    pub LookupPacks("lookup.packs"): LookupPacksParams => LookupPacksResult
);

wire_default!(
    pub struct LookupPacksParams {}
);

wire_default!(
    pub struct LookupPack {
        pub id: String,
        pub version: String,
        pub licence: String,
        pub attribution: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub bytes: u64,
        pub digest: String,
        pub url: String,
        #[serde(default)]
        pub core: bool,
        #[serde(default)]
        pub installed: bool,
    }
);

wire_default!(
    pub struct LookupPacksResult {
        #[serde(default)]
        pub packs: Vec<LookupPack>,
    }
);

method!(
    /// `lookup.install`: the user's own call: install packs.
    pub LookupInstall("lookup.install"): LookupInstallParams => LookupPacksResult
);

wire_default!(
    pub struct LookupInstallParams {
        /// Empty for the core set.
        #[serde(default)]
        pub packs: Vec<String>,
        /// The non-core packs whose licence prompt the user accepted.
        #[serde(default)]
        pub licences_accepted: Vec<String>,
    }
);

method!(
    /// `lookup.remove`: the user's own call: remove packs.
    pub LookupRemove("lookup.remove"): LookupRemoveParams => LookupPacksResult
);

wire_default!(
    pub struct LookupRemoveParams {
        #[serde(default)]
        pub packs: Vec<String>,
    }
);

method!(
    /// `media.setup`: the user's own call: set up the media sidecar.
    pub MediaSetup("media.setup"): MediaSetupParams => MediaSetupResult
);

wire_default!(
    pub struct MediaSetupParams {
        /// False only reports the download size; nothing runs.
        #[serde(default)]
        pub consent: bool,
    }
);

wire_default!(
    pub struct MediaSetupResult {
        #[serde(default)]
        pub ready: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub download_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub message: Option<String>,
    }
);

method!(
    /// `models.check`: one first-sight check of a local model, on the user's ask.
    pub ModelsCheck("models.check"): ModelsCheckParams => ModelsCheckResult
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum ModelCheckStep {
        #[default]
        Header,
        Preview,
        Smoke,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum ModelCheckState {
        #[default]
        NotChecked,
        Passed,
        Failed,
        NeedsEviction,
    }
);

wire_default!(
    pub struct ModelsCheckParams {
        pub model: String,
        pub step: ModelCheckStep,
        /// Unload a resident model if the smoke test needs it.
        #[serde(default)]
        pub evict: bool,
    }
);

wire_default!(
    pub struct ModelsCheckResult {
        pub state: ModelCheckState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub reason: Option<String>,
        /// The model `needs_eviction` would unload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub evicts: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub header: Option<ModelHeaderCheck>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub preview: Option<ModelPlacementPreview>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub smoke: Option<ModelSmokeCheck>,
    }
);

wire_default!(
    pub struct ModelHeaderCheck {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub context: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub architecture: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub quant: Option<String>,
        #[serde(default)]
        pub chat_template: bool,
        #[serde(default)]
        pub template_tools: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub tool_format: Option<String>,
        #[serde(default)]
        pub thinking: bool,
    }
);

wire_default!(
    pub struct ModelPlacementPreview {
        #[serde(default)]
        #[ts(type = "number")]
        pub context: u64,
        pub placement: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub cpu_moe_layers: Option<u64>,
    }
);

wire_default!(
    pub struct ModelSmokeCheck {
        #[serde(default)]
        pub tool_call: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub decode_tps: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub prefill_tps: Option<u64>,
    }
);
