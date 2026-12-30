//! The machine pool: the user's own computers, paired on the local network so that one can later
//! send work to another. Each call is the user's own, and none crosses between the computers.

use super::*;

wire_copy!(
    /// What one computer may do with a paired one. A pairing sets one right on each side.
    #[serde(rename_all = "snake_case")]
    pub enum PoolRight {
        /// This computer takes work from the other one.
        Serves,
        /// This computer sends work to the other one.
        Uses,
    }
);

wire!(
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
);

method!(
    /// `pool.pair_begin`: on the computer that will take work, a one-time code to enter on the one
    /// that will send it. It listens on the local network until the code is used or expires.
    pub PoolPairBegin("pool.pair_begin"): PoolPairBeginParams => PoolPairBeginResult
);

wire_default!(
    pub struct PoolPairBeginParams {
        /// The address and port to listen on; absent for every network interface and a free port.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub listen: Option<String>,
    }
);

wire!(
    pub struct PoolPairBeginResult {
        pub code: String,
        #[ts(type = "number")]
        pub expires_in_s: u64,
        /// Where this computer waits for the other one.
        pub addresses: Vec<String>,
    }
);

method!(
    /// `pool.pair_accept`: on the computer that will send work, the code the other one shows.
    pub PoolPairAccept("pool.pair_accept"): PoolPairAcceptParams => PoolPairAcceptResult
);

wire!(
    pub struct PoolPairAcceptParams {
        pub code: String,
    }
);

wire!(
    pub struct PoolPairAcceptResult {
        pub peer: PoolPeer,
    }
);

method!(
    /// `pool.peers`: the paired computers.
    pub PoolPeers("pool.peers"): PoolPeersParams => PoolPeersResult
);

wire_default!(
    pub struct PoolPeersParams {}
);

wire!(
    pub struct PoolPeersResult {
        pub peers: Vec<PoolPeer>,
        /// Whether a pairing code of this computer still waits to be used.
        pub pairing_open: bool,
        /// This computer's id, its fingerprint.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub self_id: Option<String>,
        /// This computer's name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub self_name: Option<String>,
    }
);

method!(
    /// `pool.status`: the computers this one sends work to, and whether each can be reached now.
    pub PoolStatus("pool.status"): PoolStatusParams => PoolStatusResult
);

wire_default!(
    pub struct PoolStatusParams {}
);

wire!(
    pub struct PoolStatusResult {
        pub workers: Vec<PoolWorker>,
        /// The switch for working through the relay.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub relay: Option<PoolRelayState>,
    }
);

wire_copy!(
    /// Whether the pool also works through the relay.
    #[derive(Default)]
    pub struct PoolRelayState {
        /// The user's switch.
        pub on: bool,
        /// Whether `remote.enable` is on, which the computer that takes work needs.
        pub remote_access: bool,
        /// Whether the relay refused the last pool connection because the month is used up.
        pub capped: bool,
    }
);

method!(
    /// `pool.relay.set`: the user's own call: turn the relay on or off for the pool.
    pub PoolRelaySet("pool.relay.set"): PoolRelaySetParams => PoolRelayState
);

wire_default!(
    pub struct PoolRelaySetParams {
        pub on: bool,
    }
);

method!(
    /// `pool.relay.status`: the switch and its state.
    pub PoolRelayStatus("pool.relay.status"): PoolRelayStatusParams => PoolRelayState
);

wire_default!(
    pub struct PoolRelayStatusParams {}
);

wire_copy!(
    /// Whether a computer that takes work is there.
    #[serde(rename_all = "snake_case")]
    pub enum PoolWorkerState {
        /// Not reached yet since this daemon started or since its last channel ended.
        Connecting,
        Connected,
        /// It fell silent, or could not be reached. It is still tried.
        Lost,
    }
);

wire_copy!(
    /// How busy a computer that takes work is, by its own account.
    #[serde(rename_all = "snake_case")]
    pub enum PoolWorkerLoad {
        Quiet,
        Busy,
        Saturated,
    }
);

wire!(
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
        /// How the worker is reached; none means the local network.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub path: Option<super::PoolPath>,
    }
);

wire!(
    /// What a computer that takes work says of itself: its own account, for display and placement.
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
        /// Models the worker lets this computer run.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(optional, as = "Option<Vec<String>>")]
        pub offered_models: Vec<String>,
        /// Free GPU memory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub free_vram_mb: Option<u64>,
        /// The shipped Ratio profiles it runs tasks with, by name, with their closure hashes.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        #[ts(optional, as = "Option<std::collections::BTreeMap<String, String>>")]
        pub profiles: std::collections::BTreeMap<String, String>,
    }
);

wire!(
    pub struct PoolWorkerGpu {
        pub name: String,
        #[ts(type = "number")]
        pub memory_mb: u64,
    }
);

method!(
    /// `pool.revoke`: take a right from a paired computer, or unpair it.
    pub PoolRevoke("pool.revoke"): PoolRevokeParams => PoolRevokeResult
);

wire!(
    pub struct PoolRevokeParams {
        pub id: String,
        /// The one right to take away; absent for both, which unpairs the computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub right: Option<PoolRight>,
    }
);

wire!(
    pub struct PoolRevokeResult {
        pub found: bool,
        /// Whether the other computer confirmed that it dropped its side too. When it did not (it was
        /// not connected), its own list still shows the pairing, which this computer refuses.
        pub peer_told: bool,
    }
);

wire_copy!(
    /// Why this computer takes no work from a paired one now.
    #[serde(rename_all = "snake_case")]
    pub enum PoolUnavailable {
        /// Worker mode is off.
        Off,
        /// The user paused it.
        Paused,
        /// The user's own sessions are working, or the machine is under load.
        Busy,
        /// It runs on battery.
        OnBattery,
        /// Whether it runs on battery is not known here.
        PowerUnknown,
    }
);

wire!(
    /// Worker mode: whether this computer answers the paired ones that may send it work.
    pub struct PoolWorkerMode {
        pub enabled: bool,
        /// Where it listens for them; empty when it does not.
        pub addresses: Vec<String>,
        pub paused: bool,
        /// Whether it also takes work on battery.
        pub on_battery: bool,
        /// Why it would take no work now; absent when it would.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub unavailable: Option<PoolUnavailable>,
    }
);

method!(
    /// `pool.worker.enable`: turn worker mode on or off. Off until the user turns it on.
    pub PoolWorkerEnable("pool.worker.enable"): PoolWorkerEnableParams => PoolWorkerMode
);

wire!(
    pub struct PoolWorkerEnableParams {
        pub enabled: bool,
        /// The address and port to listen on; absent for the one used before or, the first time,
        /// every network interface and a free port.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub listen: Option<String>,
        /// Take work on battery too; absent keeps what was chosen before (no, the first time).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub on_battery: Option<bool>,
    }
);

method!(
    /// `pool.worker.pause`: take no work until resumed, without closing the connections.
    pub PoolWorkerPause("pool.worker.pause"): PoolWorkerPauseParams => PoolWorkerMode
);

wire!(
    pub struct PoolWorkerPauseParams {
        pub paused: bool,
    }
);

method!(
    /// `pool.worker.status`: worker mode as it is.
    pub PoolWorkerStatus("pool.worker.status"): PoolWorkerStatusParams => PoolWorkerMode
);

wire_default!(
    pub struct PoolWorkerStatusParams {}
);

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_relay_state_is_written_as_its_three_switches() {
        let state = PoolRelayState {
            on: true,
            remote_access: false,
            capped: true,
        };
        let wire = json!({"on": true, "remote_access": false, "capped": true});
        assert_eq!(serde_json::to_value(state).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<PoolRelayState>(wire).unwrap(),
            state
        );
        let set: PoolRelaySetParams = serde_json::from_value(json!({"on": true})).unwrap();
        assert!(set.on);
        assert_eq!(PoolRelaySet::NAME, "pool.relay.set");
        assert_eq!(PoolRelayStatus::NAME, "pool.relay.status");
    }

    #[test]
    fn a_pool_status_without_the_relay_still_reads() {
        let old: PoolStatusResult = serde_json::from_value(json!({"workers": []})).unwrap();
        assert_eq!(old.relay, None);
        assert_eq!(serde_json::to_value(&old).unwrap(), json!({"workers": []}));
        let new = PoolStatusResult {
            workers: Vec::new(),
            relay: Some(PoolRelayState::default()),
        };
        let wire = serde_json::to_value(&new).unwrap();
        assert_eq!(
            serde_json::from_value::<PoolStatusResult>(wire).unwrap(),
            new
        );
    }
}
