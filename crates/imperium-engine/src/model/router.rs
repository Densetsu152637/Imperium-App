use super::*;

/// Picks a subagent's model, as [`route_noted`] does, and drops the notes.
pub fn route(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    local: Option<&dyn LocalModels>,
) -> ResolvedModel {
    route_noted(catalog, routing, fallback, request, local).model
}

/// Picks a subagent's model. Local models are considered only when `local` reports they can run
/// (loaded with a free slot, fitting in free memory, or fitting once idle models are swapped
/// out); a loaded model is preferred to loading one, and loading to swapping, and nothing in use
/// is evicted, so when memory is short the choice falls to hosted models.
///
/// Models are skipped, with a reason in the notes, when they lack a capability the task needs
/// (`vision`, `tools`, `long_context`: from the task's tags, the delegating call, or the
/// matching rule's `require`), or when a local model's expected queue wait is over
/// `routing.max_queue_wait_s` (rows reached only by a rule or a name are never skipped for
/// that).
///
/// 1. a model the agent named, if it is in the table;
/// 2. the first `[[routing.rules]]` entry matching the task's tier and tags decides: its `use`
///    list is tried in order (an explicit choice, so tier is not checked; location is), then
///    its location restriction applies to the rest. When no rule matched and
///    `routing.builtin_rules` is on, the first matching built-in task-class rule applies, but
///    its location and tier are preferences: with no suitable model there, its tier is tried in
///    every allowed location, then the task's own tier. Failing that, the built-in rules for
///    `critique`, `review`, `verify` and `proof-check` tasks prefer a CPU-lane row that can take
///    the task now (`routing.builtin_cpu_lane`), else the ranking decides;
/// 3. otherwise the suitable models (at or above the tier, in the requested location) are
///    ranked by `routing.prefer`, then by price, with unpriced models counted as free; rows
///    pinned to the CPU lane are left out, since only work that can wait belongs there and a
///    rule or a name sends it;
/// 4. otherwise `fallback`, the session's model.
pub fn route_noted(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    local: Option<&dyn LocalModels>,
) -> Routed {
    route_noted_floor(catalog, routing, fallback, request, request.tier, local)
}

/// [`route_noted`] with the lowest tier a model may have given apart from the request's `tier`,
/// which still decides which rules match: for checking a model that was asked for by name
/// against a task whose call set no tier (the floor is then the lowest tier, though rules
/// written for the default tier still match).
pub(crate) fn route_noted_floor(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    floor_tier: Tier,
    local: Option<&dyn LocalModels>,
) -> Routed {
    Router::new(catalog, routing, fallback, request, floor_tier, local).route()
}

/// Whether the user chose the model `spec` for `request`'s task (see [`Router::chosen`]).
pub(crate) fn chosen_by_user(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    users_choice: Option<&str>,
    spec: &str,
) -> bool {
    let mut router = Router::new(catalog, routing, fallback, request, request.tier, None);
    router.users_choice = users_choice;
    catalog
        .iter()
        .any(|row| row.model.spec == spec && router.chosen(row))
}

/// [`route_noted_floor`] over one row alone, to tell whether it can take the task, whoever may
/// choose it.
pub(crate) fn route_fits(
    row: CatalogModel,
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    floor_tier: Tier,
    local: Option<&dyn LocalModels>,
) -> Routed {
    let id = row.id.clone();
    let catalog = [row];
    let mut router = Router::new(&catalog, routing, fallback, request, floor_tier, local);
    router.users_choice = Some(&id);
    router.route()
}

/// [`route_noted`] for a model the user chose themselves (an agent file's, or one their
/// `escalate` list names), which a local session may therefore use though it is hosted.
pub(crate) fn route_users_choice(
    catalog: &[CatalogModel],
    routing: &RoutingSettings,
    fallback: &ResolvedModel,
    request: TaskRequest<'_>,
    users_choice: Option<&str>,
    local: Option<&dyn LocalModels>,
) -> Routed {
    let mut router = Router::new(catalog, routing, fallback, request, request.tier, local);
    router.users_choice = users_choice;
    router.route()
}

/// Whether a `[[routing.rules]]`-style rule applies to the request's tier and tags.
fn rule_matches(rule: &RoutingRule, request: &TaskRequest<'_>) -> bool {
    rule.when_tier.is_none_or(|tier| tier == request.tier)
        && rule
            .when_tag
            .as_ref()
            .is_none_or(|tag| request.tags.contains(tag))
}

/// The rules that may apply to one task: the user's first match, else the built-in task-class
/// rules, else (when neither matched) the built-in CPU-lane rules.
struct Rules<'a> {
    user: Option<&'a RoutingRule>,
    builtin: Option<RoutingRule>,
    lane: Option<RoutingRule>,
}

impl<'a> Rules<'a> {
    /// User rules first; the built-in task-class rules apply only when none of them matched,
    /// and the built-in CPU-lane rules only when neither did.
    fn select(routing: &'a RoutingSettings, request: &TaskRequest<'_>) -> Self {
        let user = routing
            .rules
            .iter()
            .find(|rule| rule_matches(rule, request));
        let builtin = if user.is_none() && routing.builtin_rules {
            RoutingSettings::builtin_rules()
                .into_iter()
                .find(|rule| rule_matches(rule, request))
        } else {
            None
        };
        let lane = if user.is_none()
            && builtin.is_none()
            && routing.builtin_rules
            && routing.builtin_cpu_lane
        {
            RoutingSettings::cpu_lane_rules()
                .into_iter()
                .find(|rule| rule_matches(rule, request))
        } else {
            None
        };
        Self {
            user,
            builtin,
            lane,
        }
    }

    /// The rule that decides the task, if any.
    fn decisive(&self) -> Option<&RoutingRule> {
        self.user.or(self.builtin.as_ref()).or(self.lane.as_ref())
    }
}

/// What the task needs of a model: from the call, its tags, and the matching rule.
fn required_capabilities(request: &TaskRequest<'_>, rule: Option<&RoutingRule>) -> Vec<Capability> {
    let mut required: Vec<Capability> = Vec::new();
    if request.needs_tools {
        required.push(Capability::Tools);
    }
    if request.tags.iter().any(|tag| tag == "vision") {
        required.push(Capability::Vision);
    }
    if request.tags.iter().any(|tag| tag == "long-context") {
        required.push(Capability::LongContext);
    }
    if let Some(rule) = rule {
        required.extend(rule.require.iter().copied());
    }
    required
}

/// One routing decision in progress: the inputs, the rules that apply and the tiers and
/// location they settle. Its methods are the questions routing asks of a catalog row (is it
/// available, does it lack a capability, is it backed up, can it make the deadline) and the
/// steps that choose a row, tried in order by [`Router::route`].
pub(super) struct Router<'a> {
    catalog: &'a [CatalogModel],
    routing: &'a RoutingSettings,
    fallback: &'a ResolvedModel,
    request: TaskRequest<'a>,
    floor_tier: Tier,
    local: Option<&'a dyn LocalModels>,
    rules: Rules<'a>,
    required: Vec<Capability>,
    /// The lowest tier a row may have: a user rule's tier is a requirement.
    tier: Tier,
    /// The tier a built-in rule would like, which is only a preference.
    preferred_tier: Tier,
    /// An agent's or user rule's location is a requirement.
    location: Option<Location>,
    /// A built-in rule's location is a preference: if no model fits its location and tier, its
    /// tier is tried in every allowed location, then the task's own tier.
    preferred_location: Option<Location>,
    /// The session's model (`fallback`) is local, so work stays on this machine unless the
    /// user chose a hosted model.
    local_session: bool,
    /// A model the user chose apart from the rules and settings; see [`route_users_choice`].
    pub(super) users_choice: Option<&'a str>,
}

impl<'a> Router<'a> {
    pub(super) fn new(
        catalog: &'a [CatalogModel],
        routing: &'a RoutingSettings,
        fallback: &'a ResolvedModel,
        request: TaskRequest<'a>,
        floor_tier: Tier,
        local: Option<&'a dyn LocalModels>,
    ) -> Self {
        let rules = Rules::select(routing, &request);
        let required = required_capabilities(&request, rules.decisive());
        let tier = rules
            .user
            .and_then(|rule| rule.tier)
            .map_or(floor_tier, |floor| floor.max(floor_tier));
        let preferred_tier = rules
            .builtin
            .as_ref()
            .and_then(|rule| rule.tier)
            .map_or(tier, |floor| floor.max(tier));
        let location = effective_location(catalog, routing, request);
        let preferred_location = rules.builtin.as_ref().and_then(|rule| rule.location);
        Self {
            catalog,
            routing,
            fallback,
            request,
            floor_tier,
            local,
            rules,
            required,
            tier,
            preferred_tier,
            location,
            preferred_location,
            local_session: is_in(catalog, fallback, Location::Local),
            users_choice: None,
        }
    }

    /// The choice, trying each step in turn; the session's model when none picks a row.
    pub(super) fn route(&self) -> Routed {
        if let Some(routed) = self.named() {
            return routed;
        }
        let mut note = None;
        if let Some(routed) = self.knowledge(&mut note) {
            return routed;
        }
        if let Some(routed) = self.by_rule(&mut note) {
            return routed;
        }
        if let Some(routed) = self.ranked(note.clone()) {
            return routed;
        }
        if let Some(routed) = self.without_deadline() {
            return routed;
        }
        if let Some(routed) = self.without_queue_limit() {
            return routed;
        }
        self.finish(self.fallback.clone(), note, true)
    }

    // ---- what routing asks of one row ----

    fn availability(&self, c: &CatalogModel) -> Availability {
        match (c.model.local, self.local) {
            (false, _) => Availability::Loaded,
            (true, Some(local)) => match self.request.session {
                Some(session) => local.availability_for(&c.model.model, session),
                None => local.availability(&c.model.model),
            },
            (true, None) => Availability::Unavailable,
        }
    }

    /// The first capability the task needs that the row lacks, as a sentence.
    fn missing(&self, c: &CatalogModel) -> Option<String> {
        self.required
            .iter()
            .find_map(|capability| match capability {
                Capability::Vision => (!c.tags.iter().any(|tag| tag == "vision"))
                    .then(|| "it reads no images (its row lacks the tag `vision`)".to_string()),
                Capability::Tools => {
                    c.tags.iter().any(|tag| tag == "no-tools").then(|| {
                        "it cannot call tools (its row has the tag `no-tools`)".to_string()
                    })
                }
                Capability::LongContext => self.long_context_gap(c),
            })
    }

    /// Why the row's context window is too small (or unknown) for a long-context task.
    fn long_context_gap(&self, c: &CatalogModel) -> Option<String> {
        let wanted = u64::from(self.routing.long_context_tokens);
        let window = c.model.context_window.or_else(|| {
            self.local
                .filter(|_| c.model.local)
                .and_then(|local| local.planned_context(&c.model.model))
        });
        match window {
            Some(window) if window >= wanted => None,
            Some(window) => Some(format!(
                "its context window of {window} tokens is under {wanted}"
            )),
            None => Some(format!(
                "its context window is unknown, and {wanted} tokens are needed"
            )),
        }
    }

    fn queue_wait(&self, c: &CatalogModel) -> u32 {
        match (c.model.local, self.local) {
            (true, Some(local)) => local.queue_wait_s(&c.model.model),
            _ => 0,
        }
    }

    fn backed_up(&self, c: &CatalogModel) -> bool {
        self.routing.max_queue_wait_s > 0 && self.queue_wait(c) > self.routing.max_queue_wait_s
    }

    /// Seconds before a local row could start generating (see `local_delay_s`).
    fn delay_s(&self, c: &CatalogModel) -> u32 {
        local_delay_s(c, self.request.session, self.local)
    }

    /// Why a row cannot make the task's deadline (see `deadline_miss_reason`). A model named in
    /// the call is never judged by the deadline.
    fn misses_deadline(&self, c: &CatalogModel) -> Option<String> {
        let limit = self.request.deadline_s?;
        if self.is_named(c) {
            return None;
        }
        deadline_miss_reason(c, self.routing, limit, self.request.session, self.local)
    }

    /// Whether the call named this row, by table id or spec.
    fn is_named(&self, c: &CatalogModel) -> bool {
        self.request
            .named
            .is_some_and(|named| c.id == named || c.model.spec == named)
    }

    /// Why the router passes over a row that could otherwise take the task. Rows reached only
    /// by a rule or a name (the CPU lane) are slow on purpose and never skipped for their queue.
    pub(super) fn skip(&self, c: &CatalogModel) -> Option<String> {
        if let Some(reason) = self.missing(c) {
            return Some(reason);
        }
        if let Some(reason) = (!c.named_only && self.backed_up(c)).then(|| {
            format!(
                "its expected queue wait of {} s is over the {} s limit (routing.max_queue_wait_s)",
                self.queue_wait(c),
                self.routing.max_queue_wait_s
            )
        }) {
            return Some(reason);
        }
        self.misses_deadline(c)
    }

    pub(super) fn usable(&self, c: &CatalogModel) -> bool {
        self.permitted(c)
            && self.availability(c) != Availability::Unavailable
            && self.skip(c).is_none()
    }

    /// A local session uses a hosted row only when the user named it: an agent file or
    /// `escalate` list (`users_choice`), the matching rule, or `knowledge_model`. Never for
    /// what the delegating agent asked, a preference, a tier or a ranking.
    pub(super) fn permitted(&self, c: &CatalogModel) -> bool {
        if !self.local_session || c.location == Location::Local {
            return true;
        }
        self.chosen(c)
    }

    /// Whether the user chose `c` for this task: by the file or `escalate` list
    /// (`users_choice`), the matching rule, or `knowledge_model`.
    pub(super) fn chosen(&self, c: &CatalogModel) -> bool {
        let is = |wanted: &str| c.id == wanted || c.model.spec == wanted;
        if self.users_choice.is_some_and(is) {
            return true;
        }
        match self.rules.user {
            Some(rule) => rule.location == Some(Location::Cloud) || rule.use_models.contains(&c.id),
            None => {
                self.request.tags.iter().any(|tag| tag == "knowledge")
                    && is(self.routing.knowledge_model.trim())
            }
        }
    }

    fn in_location(&self, c: &CatalogModel) -> bool {
        self.location.is_none_or(|wanted| c.location == wanted)
    }

    // ---- the answer and what it says about the way there ----

    /// The models passed over that were in the running, for the user to read, and whether the
    /// deadline alone passed over a local row (not its capabilities or its queue).
    fn passed_over(&self) -> (Vec<String>, bool) {
        let rule = self.rules.decisive();
        let mut by_deadline = false;
        let listed = self
            .catalog
            .iter()
            .filter(|c| self.availability(c) != Availability::Unavailable)
            .filter_map(|c| {
                let in_running = self.is_named(c)
                    || rule.is_some_and(|rule| rule.use_models.contains(&c.id))
                    || (!c.named_only && c.tier >= self.tier && self.in_location(c));
                // The CPU lane is slow on purpose, so only a deadline passes its rows over.
                let lane = rule.is_some_and(|rule| rule.cpu_lane)
                    && c.cpu_lane
                    && c.tier >= self.tier
                    && self.in_location(c);
                let reason = if in_running {
                    self.skip(c)
                } else if lane {
                    self.misses_deadline(c)
                } else {
                    None
                };
                if reason.is_some()
                    && self.missing(c).is_none()
                    && !(!c.named_only && self.backed_up(c))
                    && self.misses_deadline(c).is_some()
                {
                    by_deadline = true;
                }
                reason.map(|reason| format!("{} ({reason})", c.id))
            })
            .collect();
        (listed, by_deadline)
    }

    /// The answer with its notes: the step's own note, the models passed over, and, when the
    /// deadline moved the task to a hosted model, a sentence saying so.
    fn finish(&self, model: ResolvedModel, note: Option<String>, fell_back: bool) -> Routed {
        let (listed, by_deadline) = self.passed_over();
        let mut notes: Vec<String> = note.into_iter().collect();
        if !listed.is_empty() {
            notes.push(format!("routing skipped {}", listed.join("; ")));
        }
        // A rule's own models that could not run at all are named, not passed over in silence.
        if self.request.named.is_none()
            && let Some(rule) = self.rules.user
        {
            let row = |id: &str| self.catalog.iter().find(|c| c.id == id);
            let gone: Vec<&str> = rule
                .use_models
                .iter()
                .map(String::as_str)
                .take_while(|id| row(id).is_none_or(|c| c.model.spec != model.spec))
                .filter(|id| {
                    row(id).is_none_or(|c| self.availability(c) == Availability::Unavailable)
                })
                .collect();
            if !gone.is_empty() {
                notes.push(format!(
                    "the rule's models {} are not available, so they were passed over",
                    gone.join(", ")
                ));
            }
        }
        if by_deadline && !model.local {
            notes.push(self.deadline_note(&model));
        }
        Routed {
            model,
            notes,
            fell_back,
        }
    }

    /// The sentence for a task the deadline sent to a hosted model. "Moved" is claimed only
    /// when, without the deadline, a local row would have won.
    fn deadline_note(&self, model: &ResolvedModel) -> String {
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let moved = route_noted_floor(
            self.catalog,
            self.routing,
            self.fallback,
            open,
            self.floor_tier,
            self.local,
        )
        .model
        .local;
        let paid = model
            .pricing
            .is_some_and(|p| p.input_usd_per_mtok + p.output_usd_per_mtok > 0.0);
        if moved && paid {
            format!(
                "the deadline moved this task to a paid hosted model: {}",
                model.model
            )
        } else {
            format!(
                "the deadline passed over local models; this task runs on hosted model {}",
                model.model
            )
        }
    }

    // ---- the steps that choose a row ----

    /// A model the agent named, if it is in the table and can take the task.
    fn named(&self) -> Option<Routed> {
        self.request.named?;
        let chosen = self
            .catalog
            .iter()
            .filter(|c| self.usable(c))
            .find(|c| self.is_named(c))?;
        Some(self.finish(chosen.model.clone(), None, false))
    }

    /// Knowledge agents prefer Emperor (or `routing.knowledge_model`): after the user's rules
    /// and before the built-in tag rows. A preference: it gives way to the task's tier, an
    /// explicit location, and a row that cannot take the task now.
    fn knowledge(&self, note: &mut Option<String>) -> Option<Routed> {
        if !(self.request.tags.iter().any(|tag| tag == "knowledge")
            && self.rules.user.is_none()
            && self.routing.builtin_rules)
        {
            return None;
        }
        let wanted = self.routing.knowledge_model.trim();
        let row = if wanted.is_empty() {
            // The first Princeps row that can take the task, else the first such Emperor row.
            let princeps = self.catalog.iter().filter(|c| is_princeps(c));
            princeps
                .chain(self.catalog.iter().filter(|c| is_emperor(c)))
                .find(|c| self.usable(c) && c.tier >= self.tier && self.in_location(c))
        } else {
            self.catalog
                .iter()
                .find(|c| c.id == wanted || c.model.spec == wanted)
        };
        match row {
            Some(chosen)
                if self.usable(chosen) && chosen.tier >= self.tier && self.in_location(chosen) =>
            {
                return Some(self.finish(
                    chosen.model.clone(),
                    Some(format!(
                        "knowledge agents prefer {}: the task was sent to it",
                        chosen.id
                    )),
                    false,
                ));
            }
            None if !wanted.is_empty() => {
                *note = Some(format!(
                    "routing.knowledge_model {wanted} is not available (turned off, missing from \
                     the model folders, or not in the model table), so the knowledge task was \
                     routed normally"
                ));
            }
            Some(_) if !wanted.is_empty() => {
                *note = Some(format!(
                    "routing.knowledge_model {wanted} cannot take the knowledge task now (queue, \
                     tier or location), so it was routed normally"
                ));
            }
            _ => {}
        }
        None
    }

    /// The matching rule's choice: its `use` list in order (an explicit choice, so tier is not
    /// checked; location is), else, for work that can wait, the CPU lane.
    fn by_rule(&self, note: &mut Option<String>) -> Option<Routed> {
        let rule = self.rules.decisive()?;
        let preferred = rule
            .use_models
            .iter()
            .filter_map(|id| self.catalog.iter().find(|c| &c.id == id))
            .filter(|c| self.usable(c))
            .find(|c| self.in_location(c));
        if let Some(chosen) = preferred {
            return Some(self.finish(chosen.model.clone(), None, false));
        }
        if rule.cpu_lane {
            return self.cpu_lane(rule, note);
        }
        None
    }

    /// Work that can wait prefers the slow lane, but only a row that can take it now: a lane
    /// backed up past the limit is passed over like any other local model.
    fn cpu_lane(&self, rule: &RoutingRule, note: &mut Option<String>) -> Option<Routed> {
        let lane = self
            .catalog
            .iter()
            .filter(|c| self.usable(c))
            .filter(|c| {
                c.cpu_lane && c.tier >= self.tier && self.in_location(c) && !self.backed_up(c)
            })
            .min_by_key(|c| (std::cmp::Reverse(c.tier), self.availability(c)));
        let tag = rule.when_tag.as_deref().unwrap_or("this");
        if let Some(chosen) = lane {
            return Some(self.finish(
                chosen.model.clone(),
                Some(format!(
                    "{tag} tasks prefer the CPU lane: sent to {}",
                    chosen.id
                )),
                false,
            ));
        }
        if self.catalog.iter().any(|c| c.cpu_lane) {
            *note = Some(format!(
                "no CPU-lane row can take the {tag} task now, so it was routed by tier"
            ));
        }
        None
    }

    /// The suitable rows ranked by `routing.prefer`, then by price (see [`Router::rank`]): in
    /// the preferred location and tier, else the preferred tier anywhere allowed, else the
    /// task's own tier.
    fn ranked(&self, note: Option<String>) -> Option<Routed> {
        let chosen = self
            .best(self.preferred_location, self.preferred_tier)
            .or_else(|| self.best(None, self.preferred_tier))
            .or_else(|| self.best(None, self.tier))?;
        Some(self.finish(chosen.model.clone(), note, false))
    }

    /// Routing once more with something relaxed.
    fn again(
        &self,
        routing: &RoutingSettings,
        request: TaskRequest<'_>,
        floor_tier: Tier,
    ) -> Routed {
        let mut router = Router::new(
            self.catalog,
            routing,
            self.fallback,
            request,
            floor_tier,
            self.local,
        );
        router.users_choice = self.users_choice;
        router.route()
    }

    /// A task confined to one location (an explicit `location`, or a rule's) stays there: when
    /// only the deadline left nothing in it, drop the deadline.
    fn without_deadline(&self) -> Option<Routed> {
        let limit = self.request.deadline_s?;
        self.location?;
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let mut routed = self.again(self.routing, open, self.floor_tier);
        if routed.fell_back {
            return None;
        }
        routed.notes.insert(
            0,
            format!(
                "no model in the task's location could meet its {limit} s deadline, so the deadline was not applied"
            ),
        );
        Some(routed)
    }

    /// A task confined to one location stays there: when only the queue limit left nothing in
    /// it, take the least bad row in that location rather than the session's model, which may
    /// be somewhere else.
    fn without_queue_limit(&self) -> Option<Routed> {
        if self.location.is_none() || self.routing.max_queue_wait_s == 0 {
            return None;
        }
        let relaxed = RoutingSettings {
            max_queue_wait_s: 0,
            ..self.routing.clone()
        };
        let open = TaskRequest {
            deadline_s: None,
            ..self.request
        };
        let mut routed = self.again(&relaxed, open, open.tier);
        if routed.fell_back {
            return None;
        }
        let dropped = if self.request.deadline_s.is_some() {
            "the queue limit and the deadline were"
        } else {
            "the queue limit was"
        };
        routed.notes.insert(
            0,
            format!("every model in the task's location was backed up, so {dropped} not applied"),
        );
        Some(routed)
    }

    // ---- ranking ----

    /// The sort key of a row: not preferred by `routing.prefer`, its price (with the cost score
    /// on, plus what waiting for it costs), and how soon it is available.
    fn rank(&self, c: &CatalogModel) -> (bool, f64, Availability) {
        let preferred = match self.routing.prefer {
            Preference::Cheapest => true,
            Preference::Local => c.location == Location::Local,
            Preference::Cloud => c.location == Location::Cloud,
        };
        let price = c
            .model
            .pricing
            .map_or(0.0, |p| p.input_usd_per_mtok + p.output_usd_per_mtok);
        // With the cost score on, what waiting for the row costs is added to its price.
        let score = if self.routing.cost_score {
            price * self.routing.score_mtok
                + self.routing.wait_usd_per_min * f64::from(self.delay_s(c)) / 60.0
        } else {
            price
        };
        (!preferred, score, self.availability(c))
    }

    /// Which of two rows ranks first. Within a cent is a tie, and a tie goes to the local row.
    /// Only rows in different places can tie: within one place the scores decide exactly, which
    /// keeps the order transitive.
    fn by_rank(&self, a: &CatalogModel, b: &CatalogModel) -> std::cmp::Ordering {
        let (a_rank, b_rank) = (self.rank(a), self.rank(b));
        let (a_local, b_local) = (a.location == Location::Local, b.location == Location::Local);
        let by_score = if self.routing.cost_score
            && a_local != b_local
            && (a_rank.1 - b_rank.1).abs() < 0.01
        {
            b_local.cmp(&a_local)
        } else {
            a_rank.1.total_cmp(&b_rank.1)
        };
        a_rank
            .0
            .cmp(&b_rank.0)
            .then(by_score)
            .then(a_rank.2.cmp(&b_rank.2))
    }

    /// The best usable row at or above `tier` (in `wanted` place, if given): rows reached only
    /// by a rule or a name are left out.
    fn best(&self, wanted: Option<Location>, tier: Tier) -> Option<&'a CatalogModel> {
        self.catalog
            .iter()
            .filter(|c| self.usable(c))
            .filter(|c| {
                !c.named_only
                    && c.tier >= tier
                    && self.in_location(c)
                    && wanted.is_none_or(|w| c.location == w)
            })
            .min_by(|a, b| self.by_rank(a, b))
    }
}
