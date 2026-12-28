//! `runtime.vllm_*`: the managed vLLM install. Not built yet: every call says so.

use std::sync::Arc;

use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{
    Method, RuntimeVllmRemove, RuntimeVllmRemoveParams, RuntimeVllmRemoveResult, RuntimeVllmResult,
    RuntimeVllmSetup, RuntimeVllmSetupParams, RuntimeVllmSetupResult, RuntimeVllmStatus,
    RuntimeVllmStatusParams,
};

use crate::DaemonState;
use crate::rpc::not_built;

pub(crate) async fn status(
    _state: Arc<DaemonState>,
    _params: RuntimeVllmStatusParams,
) -> Result<RuntimeVllmResult, ErrorObject> {
    Err(not_built(RuntimeVllmStatus::NAME))
}

pub(crate) async fn setup(
    _state: Arc<DaemonState>,
    _params: RuntimeVllmSetupParams,
) -> Result<RuntimeVllmSetupResult, ErrorObject> {
    Err(not_built(RuntimeVllmSetup::NAME))
}

pub(crate) async fn remove(
    _state: Arc<DaemonState>,
    _params: RuntimeVllmRemoveParams,
) -> Result<RuntimeVllmRemoveResult, ErrorObject> {
    Err(not_built(RuntimeVllmRemove::NAME))
}
