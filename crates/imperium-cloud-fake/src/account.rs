//! The account routes and sign-out.

use std::collections::BTreeMap;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use imperium_cloud_client::account::{
    Balance, Limits, MAX_USAGE_WINDOW_DAYS, NoticeList, Revoked, Tier, UsageGroupBy, UsageQuery,
    UsageReport, UsageRow, day_number, is_date,
};
use imperium_cloud_client::error::{ErrorBody, ErrorCode};

use crate::util::{api_error, json_response};
use crate::world::{Shared, authenticate, unauthorized};

/// `GET /v1/account/balance`.
pub async fn balance(State(world): State<Shared>, headers: HeaderMap) -> Response {
    let w = world.lock().expect("fake world lock");
    if authenticate(&w, &headers).is_none() {
        return unauthorized();
    }
    let currency = w.currency();
    json_response(
        200,
        &Balance {
            currency,
            balance_micro: w.balance_micro,
            reserved_micro: 0,
            tier: Tier::Free,
            balance_display: currency.format_micro(w.balance_micro),
        },
    )
}

/// `GET /v1/account/limits`.
pub async fn limits(State(world): State<Shared>, headers: HeaderMap) -> Response {
    let w = world.lock().expect("fake world lock");
    if authenticate(&w, &headers).is_none() {
        return unauthorized();
    }
    json_response(
        200,
        &Limits {
            currency: w.currency(),
            per_request_micro: Some(5_000_000),
            daily_micro: Some(20_000_000),
            monthly_micro: Some(100_000_000),
            concurrency: Some(4),
            data_policy: w.cfg.data_policy,
        },
    )
}

/// `GET /v1/account/notices`.
pub async fn notices(State(world): State<Shared>, headers: HeaderMap) -> Response {
    let w = world.lock().expect("fake world lock");
    if authenticate(&w, &headers).is_none() {
        return unauthorized();
    }
    json_response(
        200,
        &NoticeList {
            notices: w.notices.clone(),
        },
    )
}

/// `GET /v1/account/usage?from&to&group_by`.
pub async fn usage(
    State(world): State<Shared>,
    headers: HeaderMap,
    query: Result<Query<UsageQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let w = world.lock().expect("fake world lock");
    if authenticate(&w, &headers).is_none() {
        return unauthorized();
    }
    let Ok(Query(query)) = query else {
        return api_error(
            &ErrorBody::new(
                ErrorCode::InvalidRequest,
                "group_by must be model, day or key",
            ),
            None,
        );
    };
    for date in [&query.from, &query.to].into_iter().flatten() {
        if !is_date(date) {
            return api_error(
                &ErrorBody::new(ErrorCode::InvalidRequest, "dates must be YYYY-MM-DD"),
                None,
            );
        }
    }
    if let (Some(from), Some(to)) = (&query.from, &query.to)
        && let (Some(from), Some(to)) = (day_number(from), day_number(to))
    {
        if to < from {
            return api_error(
                &ErrorBody::new(ErrorCode::InvalidRequest, "from must not be after to"),
                None,
            );
        }
        if to - from > MAX_USAGE_WINDOW_DAYS {
            return api_error(
                &ErrorBody::new(
                    ErrorCode::InvalidRequest,
                    "a usage window is at most 366 days",
                ),
                None,
            );
        }
    }
    let group_by = query.group_by.unwrap_or(UsageGroupBy::Model);
    let currency = w.currency();
    let mut groups: BTreeMap<String, UsageRow> = BTreeMap::new();
    for entry in &w.charges {
        let in_range = query.from.as_ref().is_none_or(|from| entry.day >= *from)
            && query.to.as_ref().is_none_or(|to| entry.day <= *to);
        if !in_range {
            continue;
        }
        let group = match group_by {
            UsageGroupBy::Model => entry.model.clone(),
            UsageGroupBy::Day => entry.day.clone(),
            UsageGroupBy::Key => entry.key_label.clone(),
        };
        let row = groups.entry(group.clone()).or_insert_with(|| UsageRow {
            group,
            requests: 0,
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 0,
            reasoning_tokens: 0,
            charged_micro: 0,
            estimated: false,
            developer_covered: false,
        });
        row.requests += 1;
        row.prompt_tokens += entry.prompt_tokens;
        row.completion_tokens += entry.completion_tokens;
        row.charged_micro += entry.charge.cost_micro;
    }
    let rows: Vec<UsageRow> = groups.into_values().collect();
    let total: i64 = rows.iter().map(|row| row.charged_micro).sum();
    json_response(
        200,
        &UsageReport {
            currency,
            group_by,
            rows,
            total_charged_micro: total,
            total_charged_display: currency.format_micro(total),
            agents: Default::default(),
        },
    )
}

/// `POST /v1/keys/self/revoke`: the presented key stops working at once.
pub async fn revoke_self(State(world): State<Shared>, headers: HeaderMap) -> Response {
    let mut w = world.lock().expect("fake world lock");
    let Some(key) = authenticate(&w, &headers) else {
        return unauthorized();
    };
    w.keys.remove(key.expose_secret());
    json_response(200, &Revoked { revoked: true })
}
