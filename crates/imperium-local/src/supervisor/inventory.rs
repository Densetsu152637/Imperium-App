//! Listing-time snapshot of the catalog, resident servers and available memory.

use super::*;

/// Only load diagnostics can change within a scan. Rebuild the index when replacing the rows.
#[derive(Clone)]
pub(super) struct Catalog {
    pub(super) rows: Vec<LocalModel>,
    by_id: HashMap<String, usize>,
}

impl Catalog {
    pub(super) fn new(rows: Vec<LocalModel>) -> Self {
        let mut by_id = HashMap::with_capacity(rows.len());
        for (index, model) in rows.iter().enumerate() {
            // Preserve the first match used by ID-based launch and draft selection.
            by_id.entry(model.id.clone()).or_insert(index);
        }
        Self { rows, by_id }
    }

    pub(super) fn get(&self, id: &str) -> Option<&LocalModel> {
        self.rows.get(*self.by_id.get(id)?)
    }
}

/// A single inventory pass. No supervisor lock is held while callers consume the rows.
pub struct Inventory<'a> {
    supervisor: &'a Supervisor,
    catalog: Arc<Catalog>,
    loaded: HashMap<String, LoadedStatus>,
    recovering: HashMap<String, Placement>,
    occupied: (u64, u64),
    budget: Budget,
}

/// A scanned model with its effective launch and the loader's placement estimates.
pub struct InventoryRow<'a> {
    /// Model metadata from this scan.
    pub model: &'a LocalModel,
    /// Server status when the model is loaded and serving.
    pub status: Option<&'a LoadedStatus>,
    /// Effective launch after lane settings, context sizing and tuning.
    pub launch: ModelLaunch,
    /// Memory at the configured pool size, including any draft.
    pub footprint: Footprint,
    /// Placement on the whole budget, ignoring other resident models.
    pub idle: Option<Placement>,
    /// Placement and pool beside resident models, falling back to the idle placement.
    /// Absent for loaded models and models that cannot be placed.
    pub estimate: Option<(Placement, u32)>,
    /// Whether this model is pinned to the CPU.
    pub cpu_lane: bool,
}

impl Supervisor {
    pub(super) fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(&lock(&self.models))
    }

    /// Capture the rows and resident memory once for a model listing. Recovering servers
    /// still occupy memory even though they have no visible status.
    pub fn inventory(&self) -> Inventory<'_> {
        let catalog = self.catalog();
        let budget = self.budget();
        let state = lock(&self.state);
        let statuses = self.loaded_statuses(&state);
        let mut recovering = HashMap::new();
        let mut occupied = (0, 0);
        for (id, server) in &state.loaded {
            occupied.0 += server.placement.vram_bytes;
            occupied.1 += server.placement.ram_bytes;
            if server.recovering {
                recovering.insert(id.clone(), server.placement);
            }
        }
        drop(state);
        Inventory {
            supervisor: self,
            catalog,
            loaded: statuses
                .into_iter()
                .map(|s| (s.model_id.clone(), s))
                .collect(),
            recovering,
            occupied,
            budget,
        }
    }
}

impl Inventory<'_> {
    /// Plan each model in scan order, using one sized launch for both budgets.
    pub fn rows(&self) -> impl Iterator<Item = InventoryRow<'_>> {
        self.catalog.rows.iter().map(move |model| self.row(model))
    }

    fn row<'a>(&'a self, model: &'a LocalModel) -> InventoryRow<'a> {
        let supervisor = self.supervisor;
        let status = self.loaded.get(&model.id);
        let cpu_lane = supervisor.cpu_slots(&model.id).is_some();
        let launch = supervisor.launch_for(&model.id, self.catalog.get(&model.id));
        let plan = supervisor.placement_plan(model, launch, cpu_lane);
        let backend = supervisor.backend(model.format);
        let idle = backend.and_then(|backend| plan.place(backend.as_ref(), self.budget, 0));
        let estimate = if status.is_some() {
            None
        } else {
            backend.and_then(|backend| {
                let left = self.left_beside(&model.id);
                let placed = if left == self.budget {
                    idle
                } else {
                    plan.place(backend.as_ref(), left, 0).or(idle)
                }?;
                let pool =
                    supervisor.placed_pool(model, &plan.launch, plan.drafting.draft(), &placed);
                Some((placed, pool))
            })
        };
        InventoryRow {
            model,
            status,
            footprint: plan.footprint(),
            launch: plan.launch,
            idle,
            estimate,
            cpu_lane,
        }
    }

    fn left_beside(&self, id: &str) -> Budget {
        // A recovering model is estimated as a replacement for its own server.
        let own = self.recovering.get(id);
        let vram = self.occupied.0 - own.map_or(0, |p| p.vram_bytes);
        let ram = self.occupied.1 - own.map_or(0, |p| p.ram_bytes);
        Budget {
            vram_bytes: self.budget.vram_bytes.saturating_sub(vram),
            ram_bytes: self.budget.ram_bytes.saturating_sub(ram),
            unified: self.budget.unified,
        }
    }
}
