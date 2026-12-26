//! The machine pool: the user's own computers, paired on the local network so that one can later
//! send work to another. Each call is the user's own, and none crosses between the computers.

use super::*;

/// What one computer may do with a paired one. A pairing sets one right on each side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolRight {
    /// This computer takes work from the other one.
    Serves,
    /// This computer sends work to the other one.
    Uses,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeer {
    /// The fingerprint of the other computer's key.
    pub id: String,
    pub name: String,
    /// This computer takes work from it.
    pub serves: bool,
    /// This computer sends work to it.
    pub uses: bool,
    /// Whether a channel to it is open now.
    pub connected: bool,
    pub paired_at: String,
}

/// `pool.pair_begin`: on the computer that will take work, a one-time code to enter on the one
/// that will send it. It listens on the local network until the code is used or expires.
#[derive(Debug)]
pub struct PoolPairBegin;

impl Method for PoolPairBegin {
    const NAME: &'static str = "pool.pair_begin";
    type Params = PoolPairBeginParams;
    type Result = PoolPairBeginResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairBeginParams {
    /// The address and port to listen on; absent for every network interface and a free port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub listen: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairBeginResult {
    pub code: String,
    #[ts(type = "number")]
    pub expires_in_s: u64,
    /// Where this computer waits for the other one.
    pub addresses: Vec<String>,
}

/// `pool.pair_accept`: on the computer that will send work, the code the other one shows.
#[derive(Debug)]
pub struct PoolPairAccept;

impl Method for PoolPairAccept {
    const NAME: &'static str = "pool.pair_accept";
    type Params = PoolPairAcceptParams;
    type Result = PoolPairAcceptResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairAcceptParams {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPairAcceptResult {
    pub peer: PoolPeer,
}

/// `pool.peers`: the paired computers.
#[derive(Debug)]
pub struct PoolPeers;

impl Method for PoolPeers {
    const NAME: &'static str = "pool.peers";
    type Params = PoolPeersParams;
    type Result = PoolPeersResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeersParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolPeersResult {
    pub peers: Vec<PoolPeer>,
    /// Whether a pairing code of this computer still waits to be used.
    pub pairing_open: bool,
}

/// `pool.status`: the computers this one sends work to, and whether each can be reached now.
#[derive(Debug)]
pub struct PoolStatus;

impl Method for PoolStatus {
    const NAME: &'static str = "pool.status";
    type Params = PoolStatusParams;
    type Result = PoolStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolStatusResult {
    pub workers: Vec<PoolWorker>,
}

/// Whether a computer that takes work is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolWorkerState {
    /// Not reached yet since this daemon started or since its last channel ended.
    Connecting,
    Connected,
    /// It fell silent, or could not be reached. It is still tried.
    Lost,
}

/// How busy a computer that takes work is, by its own account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PoolWorkerLoad {
    Quiet,
    Busy,
    Saturated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolWorker {
    /// The fingerprint of its key, as in `pool.peers`.
    pub id: String,
    pub name: String,
    pub state: PoolWorkerState,
    /// When it last said anything; absent when it has not since this daemon started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_heard: Option<String>,
    /// The latest round trip to it in microseconds, while it is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub round_trip_us: Option<u32>,
    /// What it last said of itself, while it is connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub report: Option<PoolWorkerReport>,
}

/// What a computer that takes work says of itself: its own account, for display and placement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolWorkerReport {
    pub cpu: String,
    pub cpu_cores: u32,
    #[ts(type = "number")]
    pub memory_mb: u64,
    pub gpus: Vec<PoolWorkerGpu>,
    /// The local models it has loaded.
    pub models: Vec<String>,
    pub load: PoolWorkerLoad,
    /// Whether it takes work now.
    pub available: bool,
    /// Why it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolWorkerGpu {
    pub name: String,
    #[ts(type = "number")]
    pub memory_mb: u64,
}

/// `pool.revoke`: take a right from a paired computer, or unpair it.
#[derive(Debug)]
pub struct PoolRevoke;

impl Method for PoolRevoke {
    const NAME: &'static str = "pool.revoke";
    type Params = PoolRevokeParams;
    type Result = PoolRevokeResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolRevokeParams {
    pub id: String,
    /// The one right to take away; absent for both, which unpairs the computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub right: Option<PoolRight>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolRevokeResult {
    pub found: bool,
    /// Whether the other computer confirmed that it dropped its side too. When it did not (it was
    /// not connected), its own list still shows the pairing, which this computer refuses.
    pub peer_told: bool,
}
