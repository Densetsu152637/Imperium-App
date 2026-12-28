//! Downloads and checks the user asks for: lookup packs, the media sidecar and model checks (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// `lookup.packs`: the reference packs and what is installed.
#[derive(Debug)]
pub struct LookupPacks;

impl Method for LookupPacks {
    const NAME: &'static str = "lookup.packs";
    type Params = LookupPacksParams;
    type Result = LookupPacksResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LookupPacksParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LookupPacksResult {
    #[serde(default)]
    pub packs: Vec<LookupPack>,
}

/// `lookup.install`: the user's own call: install packs.
#[derive(Debug)]
pub struct LookupInstall;

impl Method for LookupInstall {
    const NAME: &'static str = "lookup.install";
    type Params = LookupInstallParams;
    type Result = LookupPacksResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LookupInstallParams {
    /// Empty for the core set.
    #[serde(default)]
    pub packs: Vec<String>,
    /// The non-core packs whose licence prompt the user accepted.
    #[serde(default)]
    pub licences_accepted: Vec<String>,
}

/// `lookup.remove`: the user's own call: remove packs.
#[derive(Debug)]
pub struct LookupRemove;

impl Method for LookupRemove {
    const NAME: &'static str = "lookup.remove";
    type Params = LookupRemoveParams;
    type Result = LookupPacksResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LookupRemoveParams {
    #[serde(default)]
    pub packs: Vec<String>,
}

/// `media.setup`: the user's own call: set up the media sidecar.
#[derive(Debug)]
pub struct MediaSetup;

impl Method for MediaSetup {
    const NAME: &'static str = "media.setup";
    type Params = MediaSetupParams;
    type Result = MediaSetupResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MediaSetupParams {
    /// False only reports the download size; nothing runs.
    #[serde(default)]
    pub consent: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// `models.check`: one first-sight check of a local model, on the user's ask.
#[derive(Debug)]
pub struct ModelsCheck;

impl Method for ModelsCheck {
    const NAME: &'static str = "models.check";
    type Params = ModelsCheckParams;
    type Result = ModelsCheckResult;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ModelCheckStep {
    #[default]
    Header,
    Preview,
    Smoke,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ModelCheckState {
    #[default]
    NotChecked,
    Passed,
    Failed,
    NeedsEviction,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelsCheckParams {
    pub model: String,
    pub step: ModelCheckStep,
    /// Unload a resident model if the smoke test needs it.
    #[serde(default)]
    pub evict: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelPlacementPreview {
    #[serde(default)]
    #[ts(type = "number")]
    pub context: u64,
    pub placement: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null", optional)]
    pub cpu_moe_layers: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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
