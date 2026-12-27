use super::*;

/// Seconds before a local row could start generating: loading it (nothing when it is loaded)
/// and the queue for a slot. Hosted rows have no delay.
pub(super) fn local_delay_s(
    c: &CatalogModel,
    session: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> u32 {
    let Some(local) = local.filter(|_| c.model.local) else {
        return 0;
    };
    let availability = match session {
        Some(session) => local.availability_for(&c.model.model, session),
        None => local.availability(&c.model.model),
    };
    let load = match availability {
        Availability::Loaded | Availability::Unavailable => 0,
        Availability::Fits => local.load_s(&c.model.model),
        Availability::Swap { seconds } => seconds,
    };
    load.saturating_add(local.queue_wait_s(&c.model.model))
}

/// Why a local row cannot make a `limit`-second deadline, from its measured speed. A hosted row
/// and a row with no measurement are never judged by it.
pub(super) fn deadline_miss_reason(
    c: &CatalogModel,
    routing: &RoutingSettings,
    limit: u32,
    session: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> Option<String> {
    let local = local.filter(|_| c.model.local)?;
    let speed = local
        .tokens_per_s(&c.model.model)
        .filter(|speed| speed.is_finite() && *speed > 0.0)?;
    let start = local_delay_s(c, session, Some(local));
    let run = (f64::from(routing.deadline_tokens) / speed).ceil();
    let run = if run >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        run as u32
    };
    (start.saturating_add(run) > limit).then(|| {
        format!(
            "it would start after {start} s and run about {run} s, past the task's {limit} s deadline"
        )
    })
}

/// Why the model with this `spec` cannot make a `limit`-second deadline, for a model the user
/// chose (an agent file's `model:`), which keeps its place and is only warned about.
pub(crate) fn deadline_miss(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    spec: &str,
    limit: u32,
    session: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> Option<String> {
    let row = catalog.iter().find(|c| c.model.spec == spec)?;
    deadline_miss_reason(row, routing, limit, session, local)
}

/// The location a task is confined to: the call's, else the first matching user rule's. A rule
/// with no location whose `use` list names only local models is confined to local, as is
/// a knowledge task under a local `routing.knowledge_model` when no user rule matches.
pub(crate) fn effective_location(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    request: TaskRequest<'_>,
) -> Option<Location> {
    if request.location.is_some() {
        return request.location;
    }
    match matching_rule(routing, request) {
        Some(rule) => rule.location.or_else(|| {
            // Local when the settings say so (`local_only`), or every listed row is here and
            // local. A row that is missing says nothing about where it is.
            let local = |id: &String| {
                catalog
                    .iter()
                    .any(|row| &row.id == id && row.location == Location::Local)
            };
            (rule.local_only || !rule.use_models.is_empty() && rule.use_models.iter().all(local))
                .then_some(Location::Local)
        }),
        None => {
            let wanted = routing.knowledge_model.trim();
            let local = catalog
                .iter()
                .find(|row| row.id == wanted || row.model.spec == wanted)
                .map_or_else(
                    || {
                        wanted.split_once(':').is_some_and(|(endpoint, _)| {
                            imperium_config::is_local_endpoint(endpoint)
                        })
                    },
                    |row| row.location == Location::Local,
                );
            (local && request.tags.iter().any(|tag| tag == "knowledge")).then_some(Location::Local)
        }
    }
}

/// The first user rule matching the task.
pub(crate) fn matching_rule<'a>(
    routing: &'a RoutingSettings,
    request: TaskRequest<'_>,
) -> Option<&'a RoutingRule> {
    routing.rules.iter().find(|rule| {
        rule.when_tier.is_none_or(|tier| tier == request.tier)
            && rule
                .when_tag
                .as_ref()
                .is_none_or(|tag| request.tags.contains(tag))
    })
}

/// Whether `model` is in `wanted`: its table row says where it is, else the model itself.
pub(crate) fn is_in(catalog: &[CatalogModel], model: &ResolvedModel, wanted: Location) -> bool {
    catalog
        .iter()
        .find(|row| row.model.spec == model.spec)
        .map_or(
            // A pool worker on the user's network counts as local when the user said so.
            (model.local || model.kind == "pool-local") == (wanted == Location::Local),
            |row| row.location == wanted,
        )
}
