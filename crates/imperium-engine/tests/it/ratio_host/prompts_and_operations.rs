use super::*;

pub(super) const PROBE: &str = r#"meta { name: "probe", version: "0.1.0", description: "RatioHost test probe: one model call" }

const PROBE_MODEL: ModelRef = "probe"

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main, model: PROBE_MODEL }
{
  let said = model.generate(prompt {
    system "Answer in one word."
    data turn.message as "question"
  })
  { text: said, status: ReplyStatus.done }
}
"#;

/// Under a cost cap a hosted model without a configured price is refused (`Budget { which:
/// cost }`), and one priced at 0 is admitted.
#[test]
fn a_hosted_model_without_a_price_is_refused_under_a_cost_cap() {
    let rt = runtime();
    let mut capped = session_scope();
    capped.budget.cost = Some(1_000_000);
    let unpriced = Card {
        max_output: Some(4000),
        window: Some(32_768),
        prices: None,
        local: false,
        structured: ratio::host::Structured::None,
        logprobs: false,
        thinking_cap: false,
        reasoning_stream: false,
    };
    let (client, seen) = scripted(|_| "yes".to_owned());
    let host = host_with(
        &rt,
        capped.clone(),
        vec![entry("probe", client, Location::Cloud, unpriced)],
    );
    let outcome = run(&host, &probe("probe", PROBE), "Is it on?");
    let (kind, message) = outcome.reply.expect_err("refused");
    assert!(
        format!("{kind} {message}").to_lowercase().contains("cost"),
        "{kind}: {message}"
    );
    assert!(lock(&seen).is_empty(), "no model was called");

    let priced = Card {
        prices: Some(Prices {
            input: 0,
            output: 0,
        }),
        ..unpriced
    };
    let (client, seen) = scripted(|_| "yes".to_owned());
    let host = host_with(
        &rt,
        capped,
        vec![entry("probe", client, Location::Cloud, priced)],
    );
    let outcome = run(&host, &probe("probe", PROBE), "Is it on?");
    assert_eq!(outcome.reply.expect("admitted").text, "yes");
    assert_eq!(lock(&seen).len(), 1);
}

// ---- operations ----

#[test]
fn model_window_is_the_known_window_or_none() {
    let rt = runtime();
    let (client, _) = scripted(|_| String::new());
    let unknown = Card {
        window: None,
        ..local_card()
    };
    let host = host_with(
        &rt,
        session_scope(),
        vec![
            entry("princeps", client.clone(), Location::Local, local_card()),
            entry("bare", client, Location::Local, unknown),
        ],
    );
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    let window = |model: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op("model.window", vec![("model", Value::text(model))]),
        ))
        .expect("answered")
    };
    assert_eq!(window("princeps").as_int(), Some(32_768));
    assert!(window("bare").is_none());
    assert!(window("nowhere").is_none());
}

#[test]
fn meta_setting_reads_the_users_harness_settings_only() {
    let rt = runtime();
    let mut config = HostConfig::new(rt.handle().clone(), session_scope());
    let mut consul = BTreeMap::new();
    consul.insert("calculator".to_owned(), "mcp__calc__eval".to_owned());
    consul.insert("long".to_owned(), "x".repeat(MAX_SETTING_BYTES + 1));
    config
        .harness_settings
        .insert("user:consul".to_owned(), consul.clone());
    config
        .harness_settings
        .insert("authored:session/consul".to_owned(), consul);
    let host = RatioHost::new(config);
    let frame = root_frame(&session_scope());
    let cancel = CancelToken::new();
    let setting = |package: &str, key: &str| {
        ratio::block_on(Arc::clone(&host).operate(
            frame.clone(),
            effect(&cancel),
            op(
                "meta.setting",
                vec![("key", Value::text(key)), ("package", Value::text(package))],
            ),
        ))
    };
    assert_eq!(
        setting("user:consul", "calculator")
            .expect("answered")
            .as_text(),
        Some("mcp__calc__eval")
    );
    assert!(setting("user:consul", "unset").expect("answered").is_none());
    assert!(matches!(
        setting("user:consul", "long"),
        Err(HostError::Invalid { .. })
    ));
    assert!(
        setting("authored:session/consul", "calculator")
            .expect("answered")
            .is_none(),
        "never for an authored package"
    );
}

#[test]
fn an_approval_is_refused_unattended() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let cancel = CancelToken::new();
    let asked = ratio::block_on(Arc::clone(&host).approve(
        root_frame(&session_scope()),
        effect(&cancel),
        ratio::host::ApprovalRequest {
            kind: ratio::host::ApprovalKind::Request,
            summary: ratio::host::Labelled::plain("go?".to_owned()),
            detail: None,
        },
    ));
    assert!(matches!(
        asked,
        Err(HostError::Denied {
            by: DeniedBy::Unattended,
            ..
        })
    ));
}

/// An approval whose call is dropped before the answer leaves the desk.
#[test]
fn a_dropped_approval_leaves_the_desk() {
    let rt = runtime();
    let mut scope = session_scope();
    scope.attended = true;
    let host = host_with(&rt, scope.clone(), Vec::new());
    let cancel = CancelToken::new();
    let asked = Arc::clone(&host).approve(
        root_frame(&scope),
        effect(&cancel),
        ratio::host::ApprovalRequest {
            kind: ratio::host::ApprovalKind::Request,
            summary: ratio::host::Labelled::plain("go?".to_owned()),
            detail: None,
        },
    );
    assert_eq!(host.desk().list().len(), 1);
    drop(asked);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !host.desk().list().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(host.desk().list().is_empty());
}

/// The wall clock reports the local zone's offset (Ratio's default reports UTC as local).
#[test]
fn the_wall_clock_has_the_local_offset() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let clock = host.wall_clock();
    let now = chrono::Local::now();
    assert_eq!(clock.offset_minutes, now.offset().local_minus_utc() / 60);
    assert!((clock.utc_micros - now.timestamp_micros()).abs() < 5_000_000);
    if let Ok(expected) = std::env::var("RATIO_HOST_TZ_OFFSET") {
        assert_eq!(clock.offset_minutes.to_string(), expected);
    }
}

/// The same with `TZ` set, in a process of its own (the variable is read once per process).
#[cfg(unix)]
#[test]
fn the_wall_clock_follows_tz() {
    if std::env::var("RATIO_HOST_TZ_OFFSET").is_ok() {
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "ratio_host::prompts_and_operations::the_wall_clock_has_the_local_offset",
            "--exact",
        ])
        .env("TZ", "Etc/GMT-3")
        .env("RATIO_HOST_TZ_OFFSET", "180")
        .status()
        .expect("the test binary runs");
    assert!(status.success());
}

/// The timer fires when polled from a thread with no tokio context.
#[test]
fn the_timer_fires_outside_a_runtime_context() {
    let rt = runtime();
    let host = host_with(&rt, session_scope(), Vec::new());
    let at = std::time::Instant::now() + Duration::from_millis(50);
    ratio::block_on(host.timer(at));
    assert!(std::time::Instant::now() >= at);
}
