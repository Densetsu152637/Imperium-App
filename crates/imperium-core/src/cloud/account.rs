//! The account view: balance, caps, spend and data policy as display strings.
//!
//! The protocol has no method of its own for it, so it travels as `cloud.usage` with
//! `group_by: "account"`: one row per value, `group` being `<name>\t<display text>` and
//! `charged_micro` the amount (0 for text). Names: `balance`, `spent_today`, `spent_week`,
//! `spent_month`, `cloud_per_request`, `cloud_daily`, `cloud_monthly`, `local_session`,
//! `local_daily`, `local_monthly`, `data_policy`, `gap`, `unavailable`. A paired phone is
//! refused it (`rpc/cloud.rs`).

use chrono::{Datelike as _, Days, Local, NaiveDate, Utc};
use imperium_cloud_client::account::{Balance, Limits};
use imperium_cloud_client::currency::Currency;
use imperium_config::{Budget, BudgetScope, BudgetWindow};

use super::*;

/// The `group_by` that asks for the account view.
pub(crate) const ACCOUNT_VIEW: &str = "account";

/// Local and gateway records of the month may differ by this much, in percent, before a notice.
const GAP_PERCENT: i64 = 2;
/// Smaller differences (a cent) are rounding.
const GAP_FLOOR_MICRO: i64 = 10_000;

/// What the gateway answered, when it could be reached.
struct Remote {
    balance: Balance,
    limits: Limits,
    today: i64,
    week: i64,
    month: i64,
}

fn currency_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("currency.json")
}

async fn get<T: serde::de::DeserializeOwned>(url: &str, key: &ApiKey) -> Result<T, String> {
    let (status, body) = with_key(http()?.get(url), key).await?;
    if status != 200 {
        return Err(gateway_refusal(status));
    }
    serde_json::from_str(&body)
        .map_err(|_| "Imperium Cloud sent an answer this daemon cannot read".into())
}

async fn remote(state: &DaemonState, key: &ApiKey) -> Result<Remote, String> {
    let origin = gateway(state)?;
    let today = Utc::now().date_naive();
    let month_start = today.with_day(1).unwrap_or(today);
    let week_start = today
        .checked_sub_days(Days::new(u64::from(today.weekday().num_days_from_monday())))
        .unwrap_or(today);
    let from = month_start.min(week_start).format("%Y-%m-%d").to_string();
    let balance: Balance = get(&format!("{origin}{}", routes::BALANCE), key).await?;
    let limits: Limits = get(&format!("{origin}{}", routes::LIMITS), key).await?;
    let query = form(&[("group_by", "day".to_string()), ("from", from)]);
    let report: UsageReport = get(&format!("{origin}{}?{query}", routes::USAGE), key).await?;
    let since = |start: NaiveDate| {
        report
            .rows
            .iter()
            .filter(|row| {
                NaiveDate::parse_from_str(&row.group, "%Y-%m-%d").is_ok_and(|day| day >= start)
            })
            .map(|row| row.charged_micro)
            .fold(0_i64, i64::saturating_add)
    };
    Ok(Remote {
        today: since(today),
        week: since(week_start),
        month: since(month_start),
        balance,
        limits,
    })
}

/// What this computer booked against the `imperium` endpoint this month, in micro-units of the
/// account's currency.
fn booked_this_month(state: &DaemonState) -> i64 {
    let today = Local::now().date_naive();
    let scope = Budget {
        scope: BudgetScope::Endpoint,
        target: "imperium".to_string(),
        window: BudgetWindow::Monthly,
        ..Budget::default()
    };
    let (days, ..) = state.budgets().usage(today, today.day(), Some(&scope));
    (days.iter().map(|day| day.cost_usd).sum::<f64>() * 1e6).round() as i64
}

/// Whether the two records differ by more than [`GAP_PERCENT`].
fn differs(local: i64, cloud: i64) -> bool {
    let gap = local.saturating_sub(cloud).saturating_abs();
    gap > GAP_FLOOR_MICRO && gap.saturating_mul(100) > cloud.max(local).saturating_mul(GAP_PERCENT)
}

fn row(name: &str, micro: i64, display: &str) -> CloudUsageRow {
    CloudUsageRow {
        group: format!("{name}\t{display}"),
        requests: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        charged_micro: micro,
        estimated: false,
    }
}

/// `cloud.usage` with `group_by: "account"`. An unreachable gateway is not an error: the local
/// caps are still answered, with an `unavailable` row.
pub(super) async fn view(
    state: Arc<DaemonState>,
    params: CloudUsageParams,
) -> Result<CloudUsageResult, ErrorObject> {
    let key = stored_key(&state).ok_or_else(|| invalid(NOT_SIGNED_IN))?;
    if let Some((at, asked, answer)) = &*lock(&state.cloud().usage)
        && *asked == params
        && at.elapsed() < USAGE_CACHE
    {
        return Ok(answer.clone());
    }
    let remote = remote(&state, &key).await;
    let currency = match &remote {
        Ok(remote) => {
            if let Err(error) = write_json(&currency_file(&state), &remote.balance.currency) {
                tracing::warn!(%error, "could not record the account's currency");
            }
            Some(remote.balance.currency)
        }
        Err(_) => read_json::<Currency>(&currency_file(&state)),
    };
    // Without a currency ever seen, an amount is shown as a plain number, never with a `$`.
    let show = |micro: i64| match currency {
        Some(currency) => money::format_amount(currency, micro),
        None => format!("{:.2} (account currency)", micro as f64 / 1e6),
    };
    let amount = |name: &str, micro: i64| row(name, micro, &show(micro));
    let mut rows = Vec::new();
    match &remote {
        Ok(remote) => {
            rows.push(amount("balance", remote.balance.balance_micro));
            rows.push(amount("spent_today", remote.today));
            rows.push(amount("spent_week", remote.week));
            rows.push(amount("spent_month", remote.month));
            let caps = [
                ("cloud_per_request", remote.limits.per_request_micro),
                ("cloud_daily", remote.limits.daily_micro),
                ("cloud_monthly", remote.limits.monthly_micro),
            ];
            rows.extend(
                caps.into_iter()
                    .filter_map(|(name, micro)| Some(amount(name, micro?))),
            );
            let policy = serde_json::to_value(&remote.limits.data_policy)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string));
            if let Some(policy) = policy {
                rows.push(row("data_policy", 0, &policy));
            }
            let booked = booked_this_month(&state);
            if differs(booked, remote.month) {
                let text = format!(
                    "This computer recorded {} this month but Imperium Cloud charged {}. Other \
                     devices on the account also count towards the cloud total.",
                    show(booked),
                    show(remote.month)
                );
                rows.push(row("gap", booked.saturating_sub(remote.month), &text));
            }
        }
        Err(reason) => rows.push(row("unavailable", 0, reason)),
    }
    let local = limits(&state);
    let caps = [
        ("local_session", local.per_session_micro),
        ("local_daily", local.daily_micro),
        ("local_monthly", local.monthly_micro),
    ];
    rows.extend(
        caps.into_iter()
            .filter_map(|(name, micro)| Some(amount(name, micro?))),
    );
    let balance = remote
        .as_ref()
        .ok()
        .map(|remote| remote.balance.balance_micro);
    let answer = CloudUsageResult {
        currency: currency.map(|c| c.code().to_string()).unwrap_or_default(),
        group_by: ACCOUNT_VIEW.to_string(),
        rows,
        total_charged_micro: balance.unwrap_or_default(),
        total_charged_display: balance.map(show).unwrap_or_default(),
    };
    if remote.is_ok() {
        *lock(&state.cloud().usage) = Some((std::time::Instant::now(), params, answer.clone()));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_over_two_percent_is_reported() {
        assert!(!differs(1_000_000, 1_000_000));
        assert!(!differs(1_019_000, 1_000_000));
        assert!(differs(1_030_000, 1_000_000));
        assert!(differs(0, 500_000));
        // Under a cent is rounding.
        assert!(!differs(5_000, 0));
    }
}
