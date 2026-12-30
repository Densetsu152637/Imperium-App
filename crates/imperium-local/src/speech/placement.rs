//! Speech memory planning and reservations alongside supervised language models.

use std::fmt;
use std::sync::Arc;

use imperium_api::sync::lock;

use super::{MIB, SpeechError, SpeechServer, StopFuture};
use crate::planner::Budget;
use crate::supervisor::{SideLoad, Supervisor};

/// Memory the server needs for a model file of `model_bytes`: the weights, the working buffers
/// that grow with them, and a fixed overhead. A planning figure, not a measurement.
pub fn footprint(model_bytes: u64) -> u64 {
    model_bytes
        .saturating_add(model_bytes / 4)
        .saturating_add(256 * MIB)
}

/// Where the server runs and what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechPlacement {
    /// Offloaded to the GPU.
    pub gpu: bool,
    /// Memory reserved beside the language models.
    pub vram_bytes: u64,
    pub ram_bytes: u64,
}

/// Decides where a server needing `need` bytes runs, given the `room` left beside the loaded
/// models (`None` when no local models are supervised, so nothing is accounted) and whether it
/// may use the GPU at all. The GPU when the room there is enough, else the CPU.
pub fn place(
    need: u64,
    room: Option<Budget>,
    gpu_allowed: bool,
) -> Result<SpeechPlacement, SpeechError> {
    let Some(room) = room else {
        return Ok(SpeechPlacement {
            gpu: gpu_allowed,
            vram_bytes: 0,
            ram_bytes: 0,
        });
    };
    if gpu_allowed && room.unified && room.ram_bytes >= need {
        // One pool of memory: the GPU draws on the same RAM.
        return Ok(SpeechPlacement {
            gpu: true,
            vram_bytes: 0,
            ram_bytes: need,
        });
    }
    if gpu_allowed && !room.unified && room.vram_bytes >= need {
        return Ok(SpeechPlacement {
            gpu: true,
            vram_bytes: need,
            ram_bytes: 0,
        });
    }
    if room.ram_bytes >= need {
        return Ok(SpeechPlacement {
            gpu: false,
            vram_bytes: 0,
            ram_bytes: need,
        });
    }
    Err(SpeechError::NoRoom {
        needed_mib: need / MIB,
        available_mib: room
            .ram_bytes
            .max(if gpu_allowed { room.vram_bytes } else { 0 })
            / MIB,
    })
}

/// What the speech server asks of the memory accounting it sits beside (the language-model
/// supervisor).
pub trait Room: Send + Sync + fmt::Debug {
    /// The memory left beside the loaded models.
    fn room(&self) -> Budget;
    /// Completes once no language model is being loaded or swapped, so the room read next is
    /// not about to shrink.
    fn settled(&self) -> StopFuture<'_>;
    /// Holds `vram_bytes` and `ram_bytes` beside the models from now on, replacing what was
    /// held; `(0, 0)` gives it back.
    fn reserve(&self, vram_bytes: u64, ram_bytes: u64);
}

impl Room for Supervisor {
    fn room(&self) -> Budget {
        let budget = self.budget();
        let (vram, ram) = self
            .loaded()
            .iter()
            .fold((0u64, 0u64), |(vram, ram), model| {
                (vram + model.vram_bytes, ram + model.ram_bytes)
            });
        Budget {
            vram_bytes: budget.vram_bytes.saturating_sub(vram),
            ram_bytes: budget.ram_bytes.saturating_sub(ram),
            unified: budget.unified,
        }
    }

    fn settled(&self) -> StopFuture<'_> {
        Box::pin(Supervisor::settled(self))
    }

    fn reserve(&self, vram_bytes: u64, ram_bytes: u64) {
        self.set_side_load_for("whisper", vram_bytes, ram_bytes);
    }
}

impl SpeechServer {
    /// Accounts the server's memory beside `supervisor`'s language models from now on, and lets
    /// the supervisor ask it to give the memory back. Safe to call again.
    pub fn attach(self: &Arc<Self>, supervisor: &Arc<Supervisor>) {
        let room: Arc<dyn Room> = supervisor.clone();
        *lock(&self.room) = Some(Arc::downgrade(&room));
        let yielder: Arc<dyn SideLoad> = self.clone();
        supervisor.set_side_yielder_for("whisper", Arc::downgrade(&yielder));
        // A server already running holds its memory from before.
        let held = lock(&self.state)
            .running
            .as_ref()
            .map(|running| running.placement);
        if let Some(held) = held {
            room.reserve(held.vram_bytes, held.ram_bytes);
        }
    }
}
