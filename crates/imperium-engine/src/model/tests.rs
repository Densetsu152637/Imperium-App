use super::*;

mod characterisation;
mod deadline;
mod escalation;
mod knowledge;
mod queue;
mod ranking;
mod resolve;

fn catalog() -> Vec<CatalogModel> {
    let row = |id: &str, price: Option<f64>, tier: Tier, location: Location, tags: &[&str]| {
        CatalogModel {
            id: id.into(),
            model: ResolvedModel {
                spec: format!("endpoint:{id}"),
                endpoint: Endpoint {
                    base_url: String::new(),
                    api_key: None,
                },
                model: id.into(),
                pricing: price.map(|p| Pricing {
                    input_usd_per_mtok: p,
                    output_usd_per_mtok: p,
                    cached_input_usd_per_mtok: None,
                    cache_write_usd_per_mtok: None,
                }),
                local: false,
                context_window: None,
                kind: "openai".into(),
                reasoning: None,
            },
            tier,
            location,
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            named_only: false,
            cpu_lane: false,
        }
    };
    vec![
        row("cheap", Some(0.1), Tier::Basic, Location::Cloud, &[]),
        row("mid", Some(1.0), Tier::Standard, Location::Cloud, &["code"]),
        row("local", None, Tier::Standard, Location::Local, &["code"]),
        row("big", Some(5.0), Tier::Strong, Location::Cloud, &[]),
    ]
}

fn fallback() -> ResolvedModel {
    ResolvedModel {
        spec: "session".into(),
        endpoint: Endpoint {
            base_url: String::new(),
            api_key: None,
        },
        model: "session".into(),
        pricing: None,
        local: false,
        context_window: None,
        kind: "openai".into(),
        reasoning: None,
    }
}

fn pick(routing: &RoutingSettings, request: TaskRequest<'_>) -> String {
    route(&catalog(), routing, &fallback(), request, None).model
}

fn class_catalog() -> Vec<CatalogModel> {
    let mut rows = catalog();
    let mut frontier = rows[3].clone();
    frontier.id = "frontier".into();
    frontier.model.model = "frontier".into();
    frontier.tier = Tier::Frontier;
    rows.push(frontier);
    rows
}

fn class_pick(routing: &RoutingSettings, tags: &[String]) -> String {
    let request = TaskRequest {
        tags,
        ..TaskRequest::default()
    };
    route(&class_catalog(), routing, &fallback(), request, None).model
}

/// Local models with fixed availability, standing in for the llama.cpp supervisor.
#[derive(Debug)]
struct FakeLocal(Vec<(&'static str, Availability)>);

impl LocalModels for FakeLocal {
    fn availability(&self, model: &str) -> Availability {
        self.0
            .iter()
            .find(|(id, _)| *id == model)
            .map_or(Availability::Unavailable, |(_, availability)| *availability)
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> imperium_api::AcquireFuture<'a> {
        Box::pin(async { Err("not used".to_string()) })
    }
}

fn local_catalog() -> Vec<CatalogModel> {
    let local_row = |id: &str| {
        let mut row = catalog().remove(2);
        row.id = id.into();
        row.model.model = id.into();
        row.model.local = true;
        row
    };
    let mut rows = catalog();
    rows.retain(|c| c.id == "mid");
    rows.extend([local_row("small"), local_row("large")]);
    rows
}

/// Local models with fixed availability and queue waits, standing in for the supervisor.
#[derive(Debug)]
struct BusyLocal(Vec<(&'static str, Availability, u32)>);

impl LocalModels for BusyLocal {
    fn availability(&self, model: &str) -> Availability {
        self.0
            .iter()
            .find(|(id, ..)| *id == model)
            .map_or(Availability::Unavailable, |(_, availability, _)| {
                *availability
            })
    }

    fn queue_wait_s(&self, model: &str) -> u32 {
        self.0
            .iter()
            .find(|(id, ..)| *id == model)
            .map_or(0, |(.., wait)| *wait)
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> imperium_api::AcquireFuture<'a> {
        Box::pin(async { Err("not used".to_string()) })
    }
}

fn tagged(rows: &mut [CatalogModel], id: &str, tags: &[&str]) {
    let row = rows.iter_mut().find(|c| c.id == id).unwrap();
    row.tags = tags.iter().map(|tag| tag.to_string()).collect();
}

/// A local row's availability, load seconds, queue wait and measured speed.
type ScoredRow = (&'static str, Availability, u32, u32, Option<f64>);

/// Local models with load times, queue waits and measured speeds, for the cost score and
/// deadlines.
#[derive(Debug)]
struct ScoredLocal(Vec<ScoredRow>);

impl ScoredLocal {
    fn row(&self, model: &str) -> Option<&ScoredRow> {
        self.0.iter().find(|row| row.0 == model)
    }
}

impl LocalModels for ScoredLocal {
    fn availability(&self, model: &str) -> Availability {
        self.row(model)
            .map_or(Availability::Unavailable, |row| row.1)
    }

    fn load_s(&self, model: &str) -> u32 {
        self.row(model).map_or(0, |row| row.2)
    }

    fn queue_wait_s(&self, model: &str) -> u32 {
        self.row(model).map_or(0, |row| row.3)
    }

    fn tokens_per_s(&self, model: &str) -> Option<f64> {
        self.row(model).and_then(|row| row.4)
    }

    fn acquire<'a>(&'a self, _model: &'a str, _holder: &'a str) -> imperium_api::AcquireFuture<'a> {
        Box::pin(async { Err("not used".to_string()) })
    }
}

fn lane_catalog() -> Vec<CatalogModel> {
    let mut rows = local_catalog();
    let lane = rows.iter_mut().find(|c| c.id == "large").unwrap();
    lane.named_only = true;
    lane.cpu_lane = true;
    lane.tier = Tier::Strong;
    rows
}
