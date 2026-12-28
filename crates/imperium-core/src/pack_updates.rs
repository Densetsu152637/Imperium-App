//! `packs.*`: the updates of outside instruction packs, reviewed in the app. Not built yet: every
//! call says so.

use std::sync::Arc;

use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{
    Method, PackAcceptParams, PackDiffParams, PackDiffResult, PackNameParams, PackRow, PacksAccept,
    PacksCheck, PacksDiff, PacksList, PacksListParams, PacksListResult, PacksReject,
};

use crate::DaemonState;
use crate::rpc::not_built;

pub(crate) async fn list(
    _state: Arc<DaemonState>,
    _params: PacksListParams,
) -> Result<PacksListResult, ErrorObject> {
    Err(not_built(PacksList::NAME))
}

pub(crate) async fn check(
    _state: Arc<DaemonState>,
    _params: PackNameParams,
) -> Result<PackRow, ErrorObject> {
    Err(not_built(PacksCheck::NAME))
}

pub(crate) async fn diff(
    _state: Arc<DaemonState>,
    _params: PackDiffParams,
) -> Result<PackDiffResult, ErrorObject> {
    Err(not_built(PacksDiff::NAME))
}

pub(crate) async fn accept(
    _state: Arc<DaemonState>,
    _params: PackAcceptParams,
) -> Result<PackRow, ErrorObject> {
    Err(not_built(PacksAccept::NAME))
}

pub(crate) async fn reject(
    _state: Arc<DaemonState>,
    _params: PackNameParams,
) -> Result<PackRow, ErrorObject> {
    Err(not_built(PacksReject::NAME))
}
