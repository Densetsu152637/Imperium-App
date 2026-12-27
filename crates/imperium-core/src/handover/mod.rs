//! Who may run a session that is handed to another computer: one record on each side, the steps
//! between their states, and the marker that tells a restored data folder.
//!
//! The steps are pure: a caller writes the new record with [`save`] before it sends the message
//! a step returns, so a crash in between is only a lost message.

// The steps between the two computers have no caller until the transport is built.
#![cfg_attr(not(test), allow(dead_code))]

mod epoch;
#[cfg(test)]
mod tests;

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use epoch::Epoch;

/// The format of a record; a newer one is unreadable here, so its session stays frozen.
pub const VERSION: u32 = 1;

/// The state on the computer the session started on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Home {
    Here,
    /// The conversation is frozen and the bundle is on its way.
    Preparing,
    Away,
    /// The far side is frozen and its work is being fetched.
    Returning,
}

/// How an ownership ended. Kept for good, so an old message never revives a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    NeverActivated,
    Returned,
    Kept,
}

/// The state on the computer the session was handed to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Far {
    #[default]
    Nothing,
    Staged,
    Active,
    Frozen,
    Tombstone(Ended),
}

/// What home sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    Stage(Epoch),
    Activate(Epoch),
    Freeze(Epoch),
    /// Drop a staged copy.
    Cancel(Epoch),
    /// The work is home: erase, leaving a tombstone.
    Close(Epoch),
}

/// What the far side answers: its state and the epoch that state is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Status {
    pub far: Far,
    pub epoch: Epoch,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FarSide {
    pub state: Far,
    pub epoch: Epoch,
}

impl FarSide {
    #[must_use]
    pub fn may_run(self) -> bool {
        self.state == Far::Active
    }

    /// Applies `request`. One that is late, repeated or of an older epoch changes nothing; the
    /// answer says where this side stands either way.
    pub fn receive(&mut self, request: Request) -> Status {
        let (state, epoch) = (self.state, self.epoch);
        let next = match request {
            Request::Stage(e)
                if e > epoch && matches!(state, Far::Nothing | Far::Staged | Far::Tombstone(_)) =>
            {
                Some((Far::Staged, e))
            }
            Request::Activate(e) if (state == Far::Staged && e == epoch) => Some((Far::Active, e)),
            // Home gave up the way back and releases the session with a new epoch.
            Request::Activate(e) if state == Far::Frozen && e > epoch => Some((Far::Active, e)),
            Request::Freeze(e) if state == Far::Active && e == epoch => Some((Far::Frozen, e)),
            Request::Cancel(e)
                if (state == Far::Staged && e >= epoch)
                    || (matches!(state, Far::Nothing | Far::Tombstone(_)) && e > epoch) =>
            {
                Some((Far::Tombstone(Ended::NeverActivated), e))
            }
            Request::Close(e) if state == Far::Frozen && e == epoch => {
                Some((Far::Tombstone(Ended::Returned), e))
            }
            _ => None,
        };
        if let Some((state, epoch)) = next {
            (self.state, self.epoch) = (state, epoch);
        }
        Status {
            far: self.state,
            epoch: self.epoch,
        }
    }

    /// A staged copy that was not activated in time: it holds no new work.
    pub fn expire(&mut self) {
        if self.state == Far::Staged {
            self.state = Far::Tombstone(Ended::NeverActivated);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HomeSide {
    pub state: Home,
    pub epoch: Epoch,
}

impl Default for HomeSide {
    fn default() -> Self {
        HomeSide {
            state: Home::Here,
            epoch: Epoch::default(),
        }
    }
}

impl HomeSide {
    #[must_use]
    pub fn may_run(self) -> bool {
        self.state == Home::Here
    }

    /// Freezes the session and starts handing it over.
    pub fn begin(&mut self) -> Option<Request> {
        (self.state == Home::Here).then(|| {
            (self.state, self.epoch) = (Home::Preparing, self.epoch.next());
            Request::Stage(self.epoch)
        })
    }

    /// Gives up before the session was handed over.
    pub fn cancel(&mut self) -> Option<Request> {
        (self.state == Home::Preparing).then(|| {
            self.state = Home::Here;
            Request::Cancel(self.epoch)
        })
    }

    /// Asks the far side to stop and be fetched from.
    #[must_use]
    pub fn want_back(self) -> Option<Request> {
        (self.state == Home::Away).then_some(Request::Freeze(self.epoch))
    }

    /// The far side's work is in: the session is here again, with a new epoch.
    pub fn finish_return(&mut self) -> Option<Request> {
        (self.state == Home::Returning).then(|| {
            let far = self.epoch;
            (self.state, self.epoch) = (Home::Here, far.next());
            Request::Close(far)
        })
    }

    /// Gives up the way back and lets the far side run on.
    pub fn release(&mut self) -> Option<Request> {
        (self.state == Home::Returning).then(|| {
            (self.state, self.epoch) = (Home::Away, self.epoch.next());
            Request::Activate(self.epoch)
        })
    }

    /// Acts on what the far side said. An answer about another epoch is ignored.
    pub fn answered(&mut self, status: Status) -> Option<Request> {
        // A release whose `activate` was lost: the far side is still frozen at the old epoch.
        if self.state == Home::Away && status.far == Far::Frozen && status.epoch < self.epoch {
            return Some(Request::Activate(self.epoch));
        }
        if status.epoch != self.epoch {
            return None;
        }
        match (self.state, status.far) {
            // From here home cannot run it.
            (Home::Preparing, Far::Staged) => {
                self.state = Home::Away;
                Some(Request::Activate(self.epoch))
            }
            (Home::Away, Far::Staged) => Some(Request::Activate(self.epoch)),
            (Home::Away, Far::Frozen) => {
                self.state = Home::Returning;
                None
            }
            (Home::Away, Far::Tombstone(Ended::NeverActivated)) => {
                (self.state, self.epoch) = (Home::Here, self.epoch.next());
                None
            }
            _ => None,
        }
    }
}

/// The record one side keeps in `<data>/handover/<session>.json`. It holds no conversation text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub lineage: String,
    pub epoch: Epoch,
    /// The other computer's name.
    pub peer: String,
    pub state: State,
    /// The last bundle sent, and how many events it held.
    pub bundle_sha256: String,
    pub events: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Home(Home),
    Far(Far),
}

/// What is on disk for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    Never,
    Record(Record),
    /// Damaged or newer than this build: it never means the session may run here.
    Unreadable,
}

impl Loaded {
    /// Why nothing may be added to the session here, if so.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        match self {
            Loaded::Never => None,
            Loaded::Record(record) => match record.state {
                State::Home(Home::Here) | State::Far(Far::Active) => None,
                _ => Some(format!("this session runs on `{}`", record.peer)),
            },
            Loaded::Unreadable => {
                Some("the record of who may run this session cannot be read".into())
            }
        }
    }
}

#[must_use]
pub fn load(path: &Path) -> Loaded {
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Loaded::Never,
        Err(_) => Loaded::Unreadable,
        Ok(bytes) => match serde_json::from_slice::<Record>(&bytes) {
            Ok(record) if record.version <= VERSION => Loaded::Record(record),
            _ => Loaded::Unreadable,
        },
    }
}

/// Writes `record` in one step and flushes it: only then may the message that depends on it go.
pub fn save(path: &Path, record: &Record) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the record needs a folder"))?;
    std::fs::create_dir_all(folder)?;
    let partial = path.with_extension("json.new");
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(&serde_json::to_vec(record)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, path)?;
    // The new name is durable only with its folder; Windows cannot open one for this.
    #[cfg(unix)]
    std::fs::File::open(folder)?.sync_all()?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The marker kept in the data folder and once outside it: a change count and a hash of the
/// handed-over list, so its size does not grow with the number of hand-overs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub counter: u64,
    pub records_sha256: String,
}

impl Marker {
    /// The marker after a change, over `records` as `(lineage, epoch, peer)`.
    #[must_use]
    pub fn after(previous: Option<&Marker>, records: &[(String, Epoch, String)]) -> Marker {
        let mut sorted = records.to_vec();
        sorted.sort();
        let mut hash = Sha256::new();
        for (lineage, epoch, peer) in sorted {
            hash.update(format!("{lineage}\0{}\0{peer}\n", epoch.0));
        }
        Marker {
            counter: previous.map_or(1, |marker| marker.counter.saturating_add(1)),
            records_sha256: hex(&hash.finalize()),
        }
    }

    /// The name of the outside copy in the secret store: one per data folder.
    #[must_use]
    pub fn secret_name(data_dir: &Path) -> String {
        let hash = Sha256::digest(data_dir.as_os_str().as_encoded_bytes());
        // A secret name holds at most 64 characters: 20 bytes of the hash fit.
        format!("imperium.handover.{}", hex(&hash[..20]))
    }
}

/// Whether the installation counts as restored: the two copies differ, or one is missing.
#[must_use]
pub fn restored(inside: Option<&Marker>, outside: Option<&Marker>) -> bool {
    inside != outside
}
