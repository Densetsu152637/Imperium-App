use super::*;

method!(
    /// `pet.list`: installed pets, the selected one, and its current state. Installed pets are
    /// listed even when `pets.enabled` is false; `selected` and `state` are then null.
    pub PetList("pet.list"): PetListParams => PetListResult
);

wire_default!(
    pub struct PetListParams {}
);

wire!(
    pub struct PetListResult {
        pub pets: Vec<PetInfo>,
        /// None when pets are off or none is installed.
        pub selected: Option<String>,
        pub state: Option<PetStateInfo>,
    }
);

wire!(
    pub struct PetInfo {
        pub id: String,
        pub display_name: String,
        pub description: String,
        pub author: String,
        pub license: String,
        pub cell_width: u32,
        pub cell_height: u32,
        /// Animations the pet draws (a strip exists for each).
        pub drawn: Vec<String>,
        /// The package's `pet.json`, unparsed.
        pub pet_json: String,
    }
);

/// Notification sent to every client when the pet's animation changes.
pub const PET_STATE: &str = "pet.state";

wire!(
    pub struct PetStateInfo {
        pub pet_id: String,
        pub animation: String,
        pub frames: u32,
        /// Per-frame durations in milliseconds.
        pub durations: Vec<u32>,
        pub looping: bool,
        /// When the animation started, so every client draws it in phase.
        #[ts(type = "number")]
        pub since_unix_ms: u64,
        pub hidden: bool,
        /// The daemon's clock when it sent this. A client takes the difference to its own clock and
        /// draws by the daemon's, so its own clock may be wrong. Absent from an older daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub now_unix_ms: Option<u64>,
    }
);

method!(
    /// `pet.strip`: a pet's strip image for an animation. Works without the pet engine, but then
    /// `pet_id` is required (there is no selected pet).
    pub PetStrip("pet.strip"): PetStripParams => PetStripResult
);

wire!(
    pub struct PetStripParams {
        pub animation: String,
        /// The pet to draw; the selected pet when absent.
        #[serde(default)]
        pub pet_id: Option<String>,
    }
);

wire!(
    pub struct PetStripResult {
        /// The strip PNG, base64-encoded.
        pub png_base64: String,
    }
);

method!(
    /// `pet.interact`: the user patted or clicked the pet.
    pub PetInteract("pet.interact"): PetInteractParams => PetInteractResult
);

wire!(
    pub struct PetInteractParams {
        /// `pat`, `hide`, or `show`.
        pub kind: String,
    }
);

wire_default!(
    pub struct PetInteractResult {}
);

#[cfg(test)]
mod tests {
    use super::*;

    /// A client and a daemon of different ages still understand each other's `pet.state`.
    #[test]
    fn a_pet_state_without_the_daemon_clock_still_parses() {
        let older = serde_json::json!({
            "pet_id": "pixel-clawd", "animation": "idle", "frames": 2, "durations": [280, 110],
            "looping": true, "since_unix_ms": 5, "hidden": false,
        });
        let state: PetStateInfo = serde_json::from_value(older.clone()).unwrap();
        assert_eq!(state.now_unix_ms, None);
        assert_eq!(serde_json::to_value(&state).unwrap(), older);

        let mut newer = older;
        newer["now_unix_ms"] = 9.into();
        let state: PetStateInfo = serde_json::from_value(newer.clone()).unwrap();
        assert_eq!(state.now_unix_ms, Some(9));
        assert_eq!(serde_json::to_value(&state).unwrap(), newer);
    }
}
