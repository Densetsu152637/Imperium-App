//! The input tools against a real browser and a fixture page: clicks by ref and by coordinate
//! (double and right clicks), hover menus, dragging, wheel scrolling, typing and key chords
//! into inputs, form values (text, checkbox, select), history navigation, tabs, waiting and
//! `browser_batch`.
//!
//! Each test runs where Chrome, Chromium or Edge is installed and is skipped elsewhere (on CI
//! the browser is required).

use serde_json::{Value, json};

use super::browser_for_tests;
use super::read_tests::{call, serve, tools_in};
use super::tools::BrowserTools;
use imperium_api::ToolProvider;

const LAB: &str = include_str!("../../tests/fixtures/browser/input/lab.html");
const TWO: &str = include_str!("../../tests/fixtures/browser/input/two.html");

/// The ref the page gave the first element whose role, name or value contains `query`.
pub(super) async fn ref_of(tools: &BrowserTools, query: &str) -> String {
    let found = call(tools, "browser_find", json!({"query": query}))
        .await
        .unwrap_or_else(|error| panic!("find {query}: {error}"));
    found
        .split("[ref_")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .map(|number| format!("ref_{number}"))
        .unwrap_or_else(|| panic!("no ref for {query} in\n{found}"))
}

/// The lab page's state lines (`clicks=2` and so on), from the page's visible text.
async fn state(tools: &BrowserTools) -> String {
    call(tools, "browser_get_text", json!({}))
        .await
        .expect("get_text")
}

fn has(state: &str, line: &str) -> bool {
    state.lines().any(|found| found.trim() == line)
}

#[track_caller]
fn assert_state(state: &str, line: &str) {
    assert!(has(state, line), "expected {line:?} in\n{state}");
}

/// The tools on the lab page.
async fn lab() -> Option<(
    BrowserTools,
    super::proxy::PortGrant,
    tempfile::TempDir,
    String,
)> {
    let program = browser_for_tests()?;
    let site = serve(vec![("/lab", LAB.to_string()), ("/two", TWO.to_string())]).await;
    let dir = tempfile::tempdir().unwrap();
    let (tools, grant) = tools_in(&program, dir.path(), &site, None);
    call(
        &tools,
        "browser_navigate",
        json!({"url": format!("{site}/lab")}),
    )
    .await
    .unwrap();
    Some((tools, grant, dir, site))
}

#[tokio::test]
async fn click_by_ref_and_by_coordinate_with_real_events() {
    let Some((tools, _grant, _dir, site)) = lab().await else {
        return;
    };
    let button = ref_of(&tools, "Increment").await;
    let done = call(&tools, "browser_click", json!({"ref": button}))
        .await
        .unwrap();
    assert!(done.contains("Clicked"), "{done}");
    assert_state(&state(&tools).await, "clicks=1");
    // The button is at (20, 20), 120 by 40: a point inside it.
    call(&tools, "browser_click", json!({"x": 80, "y": 40}))
        .await
        .unwrap();
    // A point outside every element clicks nothing.
    call(&tools, "browser_click", json!({"x": 700, "y": 500}))
        .await
        .unwrap();
    let after = state(&tools).await;
    assert_state(&after, "clicks=2");
    // Every mouse and key event the page saw came from the browser's input, none from a script.
    assert_state(&after, "untrusted=0");

    // A ref below the fold is scrolled to and clicked.
    let bottom = ref_of(&tools, "Bottom button").await;
    call(&tools, "browser_click", json!({"ref": bottom}))
        .await
        .unwrap();
    assert_state(&state(&tools).await, "bottom=1");

    // A point outside the viewport is refused, saying so.
    let error = call(&tools, "browser_click", json!({"x": 9000, "y": 10}))
        .await
        .unwrap_err();
    assert!(error.contains("outside the viewport"), "{error}");
    // A ref of an earlier page is refused.
    call(
        &tools,
        "browser_navigate",
        json!({"url": format!("{site}/two")}),
    )
    .await
    .unwrap();
    let error = call(&tools, "browser_click", json!({"ref": button}))
        .await
        .unwrap_err();
    assert!(error.contains("earlier page"), "{error}");
}

#[tokio::test]
async fn double_and_right_clicks_and_hover_menus() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let double = ref_of(&tools, "Double target").await;
    call(&tools, "browser_click", json!({"ref": double, "clicks": 2}))
        .await
        .unwrap();
    let context = ref_of(&tools, "Context target").await;
    call(
        &tools,
        "browser_click",
        json!({"ref": context, "button": "right"}),
    )
    .await
    .unwrap();
    // By coordinate too: the context target is at (300, 20).
    call(
        &tools,
        "browser_click",
        json!({"x": 360, "y": 40, "button": "right"}),
    )
    .await
    .unwrap();
    let after = state(&tools).await;
    assert_state(&after, "dblclick=1");
    assert_state(&after, "contextmenu=2");

    // The submenu is not on the page until the pointer is over the menu.
    assert!(!after.contains("Sub item"), "{after}");
    let menu = ref_of(&tools, "Menu").await;
    call(&tools, "browser_hover", json!({"ref": menu}))
        .await
        .unwrap();
    let hovered = state(&tools).await;
    assert_state(&hovered, "hover=1");
    assert!(hovered.contains("Sub item"), "{hovered}");
    let sub = ref_of(&tools, "Sub item").await;
    call(&tools, "browser_click", json!({"ref": sub}))
        .await
        .unwrap();
    assert_state(&state(&tools).await, "sub=1");
    // Moving the pointer away closes it again.
    call(&tools, "browser_hover", json!({"x": 700, "y": 500}))
        .await
        .unwrap();
    assert!(!state(&tools).await.contains("Sub item"));
}

#[tokio::test]
async fn dragging_moves_a_slider_by_ref_and_by_point() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let knob = ref_of(&tools, "Knob").await;
    let done = call(
        &tools,
        "browser_drag",
        json!({"from_ref": knob, "to_x": 300, "to_y": 305}),
    )
    .await
    .unwrap();
    assert!(done.contains("Dragged"), "{done}");
    let moved = state(&tools).await;
    let left: i32 = moved
        .lines()
        .find_map(|line| line.trim().strip_prefix("drag="))
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no drag in\n{moved}"));
    assert!((280..=296).contains(&left), "knob at {left}\n{moved}");
    // And back, by points: the knob's centre is at its left edge plus 12.
    call(
        &tools,
        "browser_drag",
        json!({"from_x": left + 12, "from_y": 305, "to_x": 100, "to_y": 305}),
    )
    .await
    .unwrap();
    let again = state(&tools).await;
    let left: i32 = again
        .lines()
        .find_map(|line| line.trim().strip_prefix("drag="))
        .and_then(|number| number.parse().ok())
        .unwrap();
    assert!((80..=96).contains(&left), "knob at {left}\n{again}");
}

#[tokio::test]
async fn the_wheel_scrolls_and_scroll_to_brings_an_element_into_view() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let down = call(&tools, "browser_scroll", json!({"amount": 5}))
        .await
        .unwrap();
    assert!(down.contains("y=500"), "{down}");
    let up = call(
        &tools,
        "browser_scroll",
        json!({"direction": "up", "amount": 10}),
    )
    .await
    .unwrap();
    assert!(up.contains("y=0"), "{up}");
    // The element far below is not in the default read until it is scrolled to.
    let bottom = ref_of(&tools, "Bottom button").await;
    let before = call(&tools, "browser_read_page", json!({})).await.unwrap();
    assert!(!before.contains("Bottom button"), "{before}");
    let done = call(&tools, "browser_scroll_to", json!({"ref": bottom}))
        .await
        .unwrap();
    assert!(done.contains("into view"), "{done}");
    let after = call(&tools, "browser_read_page", json!({})).await.unwrap();
    assert!(after.contains("Bottom button"), "{after}");
}

#[tokio::test]
async fn a_tab_in_typed_text_does_not_reach_a_password_field_without_a_form() {
    let Some(program) = browser_for_tests() else {
        return;
    };
    let page =
        r#"<input aria-label="User name" autofocus><input type="password" aria-label="Password">"#;
    let site = serve(vec![("/login", page.to_string())]).await;
    let dir = tempfile::tempdir().unwrap();
    let (tools, _grant) = tools_in(&program, dir.path(), &site, None);
    call(
        &tools,
        "browser_navigate",
        json!({"url": format!("{site}/login")}),
    )
    .await
    .unwrap();
    let name = ref_of(&tools, "User name").await;
    let error = call(
        &tools,
        "browser_type",
        json!({"ref": name, "text": "me\thunter2"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("password"), "{error}");
}

#[tokio::test]
async fn typing_and_key_chords_go_into_the_focused_input() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let name = ref_of(&tools, "Your name").await;
    call(&tools, "browser_click", json!({"ref": name}))
        .await
        .unwrap();
    call(&tools, "browser_type", json!({"text": "Hello, World!"}))
        .await
        .unwrap();
    assert_state(&state(&tools).await, "name=Hello, World!");
    // Select all and type over it; delete a character; the chords are real key events.
    call(&tools, "browser_key", json!({"keys": "ctrl+a"}))
        .await
        .unwrap();
    call(&tools, "browser_type", json!({"text": "Ada"}))
        .await
        .unwrap();
    assert_state(&state(&tools).await, "name=Ada");
    call(&tools, "browser_key", json!({"keys": "BackSpace"}))
        .await
        .unwrap();
    assert_state(&state(&tools).await, "name=Ad");
    call(
        &tools,
        "browser_key",
        json!({"keys": "Left Backspace", "repeat": 1}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "name=d");
    // A chord with shift is seen as one, and moves the focus back from the field.
    call(&tools, "browser_key", json!({"keys": "shift+Tab"}))
        .await
        .unwrap();
    let after = state(&tools).await;
    assert!(
        after
            .lines()
            .any(|line| line.starts_with("keys=") && line.contains("shift+Tab")),
        "{after}"
    );
    // Typing into a ref focuses it first; Enter in a textarea is a new line.
    let notes = ref_of(&tools, "Notes").await;
    call(
        &tools,
        "browser_type",
        json!({"ref": notes, "text": "one\ntwo"}),
    )
    .await
    .unwrap();
    let typed = state(&tools).await;
    assert_state(&typed, "notes=\"one\\ntwo\"");
    assert_state(&typed, "focus=Notes");
    assert_state(&typed, "untrusted=0");
    // A key that does not exist is refused, naming what to write.
    let error = call(&tools, "browser_key", json!({"keys": "F13"}))
        .await
        .unwrap_err();
    assert!(error.contains("not a key chord"), "{error}");
}

/// The call as the engine makes it after the user approved it: judged live, then run.
async fn approved_call(
    tools: &BrowserTools,
    name: &str,
    arguments: Value,
) -> Result<String, String> {
    let live = tools.check_live(name, &arguments.to_string()).await?;
    assert!(live.fresh && live.check.ask, "{name} is asked about");
    call(tools, name, arguments).await
}

#[tokio::test]
async fn form_input_sets_text_checkbox_select_and_range_fields() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let name = ref_of(&tools, "Your name").await;
    call(
        &tools,
        "browser_form_input",
        json!({"ref": name, "value": "first"}),
    )
    .await
    .unwrap();
    call(
        &tools,
        "browser_form_input",
        json!({"ref": name, "value": "Ada Lovelace"}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "name=Ada Lovelace");
    call(
        &tools,
        "browser_form_input",
        json!({"ref": name, "value": ""}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "name=");

    // Ticking a box that agrees to something is consequential: without the user's approval of
    // that very element it is refused, and nothing changes.
    let agree = ref_of(&tools, "Agree").await;
    let tick = json!({"ref": agree, "value": true});
    let error = call(&tools, "browser_form_input", tick.clone())
        .await
        .unwrap_err();
    assert!(error.contains("not the one that was approved"), "{error}");
    assert_state(&state(&tools).await, "agree=false");
    approved_call(&tools, "browser_form_input", tick.clone())
        .await
        .unwrap();
    assert_state(&state(&tools).await, "agree=true");
    // Already so: nothing to do.
    approved_call(&tools, "browser_form_input", tick)
        .await
        .unwrap();
    assert_state(&state(&tools).await, "agree=true");
    // The approval was spent: unticking is asked about afresh.
    let untick = json!({"ref": agree, "value": false});
    let error = call(&tools, "browser_form_input", untick.clone())
        .await
        .unwrap_err();
    assert!(error.contains("not the one that was approved"), "{error}");
    assert_state(&state(&tools).await, "agree=true");
    approved_call(&tools, "browser_form_input", untick)
        .await
        .unwrap();
    assert_state(&state(&tools).await, "agree=false");

    let colour = ref_of(&tools, "Colour").await;
    call(
        &tools,
        "browser_form_input",
        json!({"ref": colour, "value": "Green"}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "colour=g");
    call(
        &tools,
        "browser_form_input",
        json!({"ref": colour, "value": "b"}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "colour=b");
    let error = call(
        &tools,
        "browser_form_input",
        json!({"ref": colour, "value": "Mauve"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("no option"), "{error}");
    assert!(
        !error.contains("Red"),
        "the page's options are not echoed: {error}"
    );

    let level = ref_of(&tools, "Level").await;
    call(
        &tools,
        "browser_form_input",
        json!({"ref": level, "value": 7}),
    )
    .await
    .unwrap();
    assert_state(&state(&tools).await, "level=7");

    // A button is not a field.
    let button = ref_of(&tools, "Increment").await;
    let error = call(
        &tools,
        "browser_form_input",
        json!({"ref": button, "value": "x"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("not a field"), "{error}");
}

#[tokio::test]
async fn navigation_goes_to_urls_and_through_history_and_a_new_tab_opens() {
    let Some((tools, _grant, _dir, site)) = lab().await else {
        return;
    };
    let two = call(
        &tools,
        "browser_navigate",
        json!({"url": format!("{site}/two")}),
    )
    .await
    .unwrap();
    assert!(two.contains("Lab two"), "{two}");
    let back = call(&tools, "browser_navigate", json!({"url": "back"}))
        .await
        .unwrap();
    assert!(back.contains("Input lab"), "{back}");
    let forward = call(&tools, "browser_navigate", json!({"url": "forward"}))
        .await
        .unwrap();
    assert!(forward.contains("Lab two"), "{forward}");
    let error = call(&tools, "browser_navigate", json!({"url": "forward"}))
        .await
        .unwrap_err();
    assert!(error.contains("no later page"), "{error}");
    let error = call(
        &tools,
        "browser_navigate",
        json!({"url": "file:///etc/passwd"}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("not an http or https URL"), "{error}");

    let tab = call(
        &tools,
        "browser_tab_new",
        json!({"url": format!("{site}/lab")}),
    )
    .await
    .unwrap();
    assert!(tab.contains("Input lab") && tab.contains("tab 2"), "{tab}");
    let blank = call(&tools, "browser_tab_new", json!({})).await.unwrap();
    assert!(blank.contains("tab 3"), "{blank}");
}

#[tokio::test]
async fn waiting_lets_a_page_finish_what_it_does_on_its_own() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let waited = call(&tools, "browser_wait", json!({"seconds": 1.5}))
        .await
        .unwrap();
    assert!(waited.contains("Waited"), "{waited}");
    assert!(state(&tools).await.contains("Late arrival"));
    assert!(
        call(&tools, "browser_wait", json!({"seconds": 99}))
            .await
            .is_err(),
        "a wait is bounded"
    );
}

#[tokio::test]
async fn a_selector_is_refused_by_every_tool_naming_the_new_parameters() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    for name in [
        "browser_click",
        "browser_hover",
        "browser_drag",
        "browser_scroll",
        "browser_scroll_to",
        "browser_type",
        "browser_key",
        "browser_form_input",
        "browser_wait",
        "browser_read_page",
        "browser_navigate",
    ] {
        let arguments = json!({"selector": "#inc", "text": "x", "keys": "a", "url": "back"});
        let error = call(&tools, name, arguments.clone()).await.unwrap_err();
        assert!(
            error.contains("selector") && error.contains("ref") && error.contains("x and y"),
            "{name}: {error}"
        );
        assert!(tools.check(name, &arguments.to_string()).is_err(), "{name}");
    }
    assert_state(&state(&tools).await, "clicks=0");
}

#[tokio::test]
async fn a_batch_judges_each_item_and_stops_at_the_first_failure() {
    let Some((tools, _grant, _dir, _site)) = lab().await else {
        return;
    };
    let button = ref_of(&tools, "Increment").await;
    let name = ref_of(&tools, "Your name").await;
    // Judged before anything runs: an action that cannot run refuses the whole batch, and
    // nothing in it ran.
    let refused = json!({"actions": [
        {"name": "browser_click", "arguments": {"ref": button}},
        {"name": "browser_click", "arguments": {"selector": "#inc"}},
    ]});
    let error = call(&tools, "browser_batch", refused.clone())
        .await
        .unwrap_err();
    assert!(
        error.contains("action 2") && error.contains("selector"),
        "{error}"
    );
    assert!(tools.check("browser_batch", &refused.to_string()).is_err());
    assert_state(&state(&tools).await, "clicks=0");
    for bad in [
        json!({"actions": []}),
        json!({"actions": [{"name": "browser_batch", "arguments": {"actions": []}}]}),
        json!({"actions": [{"name": "browser_download", "arguments": {"url": "http://a.b/c"}}]}),
        json!({"actions": [{"name": "run_command", "arguments": {}}]}),
    ] {
        assert!(
            tools.check("browser_batch", &bad.to_string()).is_err(),
            "{bad}"
        );
    }

    // A batch of writes asks, and lists what it will do.
    let good = json!({"actions": [
        {"name": "browser_click", "arguments": {"ref": button}},
        {"name": "browser_click", "arguments": {"ref": button}},
        {"name": "browser_form_input", "arguments": {"ref": name, "value": "Batch"}},
        {"name": "browser_wait", "arguments": {"seconds": 0}},
    ]});
    let check = tools.check("browser_batch", &good.to_string()).unwrap();
    assert!(check.ask);
    assert!(
        check
            .summary
            .contains("1. left click button \"Increment\" (ref_")
            && check.summary.contains("4. wait")
            && !check.summary.contains("Batch"),
        "{}",
        check.summary
    );
    let done = call(&tools, "browser_batch", good).await.unwrap();
    assert!(done.contains("All 4 actions ran"), "{done}");
    let after = state(&tools).await;
    assert_state(&after, "clicks=2");
    assert_state(&after, "name=Batch");

    // The second action fails (a ref nothing gave out): the first ran, the third did not.
    let failing = json!({"actions": [
        {"name": "browser_click", "arguments": {"ref": button}},
        {"name": "browser_click", "arguments": {"ref": "ref_9999"}},
        {"name": "browser_click", "arguments": {"ref": button}},
    ]});
    let error = call(&tools, "browser_batch", failing).await.unwrap_err();
    assert!(error.contains("Action 1 (browser_click)"), "{error}");
    assert!(error.contains("Action 2 (browser_click) failed"), "{error}");
    assert!(error.contains("1 of 3 actions ran, 1 did not"), "{error}");
    assert!(!error.contains("Action 3"), "{error}");
    assert_state(&state(&tools).await, "clicks=3");

    // Even a batch of only reading and scrolling asks: a batch is approved afresh every time.
    let quiet = json!({"actions": [
        {"name": "browser_scroll", "arguments": {}},
        {"name": "browser_wait", "arguments": {"seconds": 0}},
    ]});
    assert!(
        tools
            .check("browser_batch", &quiet.to_string())
            .unwrap()
            .ask
    );
}

#[test]
fn a_batch_asks_every_time_and_puts_each_action_to_the_rules() {
    let tools = super::read_tests::tools_without_browser();
    // "Always this session" for one batch must not let the next, different one run unasked.
    assert!(tools.always_asks("browser_batch"));
    assert!(!tools.always_asks("browser_click"));
    let batch = json!({"actions": [
        {"name": "browser_scroll", "arguments": {}},
        {"name": "browser_type", "arguments": {"text": "hi"}},
        {"name": "browser_navigate", "arguments": {"url": "https://other.example/"}},
    ]})
    .to_string();
    // Each action is offered to the permission rules as the call it is, so a deny rule on
    // browser_type or browser_navigate reaches inside the batch.
    let inside: Vec<(String, bool)> = tools
        .contained_calls("browser_batch", &batch)
        .unwrap()
        .into_iter()
        .map(|call| (call.name, call.ask))
        .collect();
    assert_eq!(
        inside,
        [
            ("browser_scroll".to_string(), false),
            ("browser_type".to_string(), true),
            ("browser_navigate".to_string(), true),
        ]
    );
    // A batch that cannot be judged is refused, not waved through with nothing to judge.
    let bad = json!({"actions": [{"name": "browser_click", "arguments": {}}]}).to_string();
    assert!(tools.contained_calls("browser_batch", &bad).is_err());
    assert!(
        tools
            .contained_calls("browser_click", r#"{"ref":"ref_1"}"#)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn what_asks_is_decided_per_tool_and_the_summaries_never_show_typed_text() {
    // No browser needed: the checks only read the arguments.
    let tools = super::read_tests::tools_without_browser();
    let check = |name: &str, arguments: Value| tools.check(name, &arguments.to_string()).unwrap();
    for (name, arguments) in [
        ("browser_click", json!({"ref": "ref_1"})),
        ("browser_hover", json!({"x": 1, "y": 2})),
        (
            "browser_drag",
            json!({"from_ref": "ref_1", "to_x": 5, "to_y": 5}),
        ),
        ("browser_type", json!({"text": "secret"})),
        ("browser_key", json!({"keys": "Enter"})),
        (
            "browser_form_input",
            json!({"ref": "ref_1", "value": "secret"}),
        ),
        ("browser_navigate", json!({"url": "back"})),
        ("browser_navigate", json!({"url": "https://other.example/"})),
        ("browser_tab_new", json!({"url": "https://other.example/"})),
    ] {
        assert!(check(name, arguments).ask, "{name}");
    }
    for (name, arguments) in [
        ("browser_scroll", json!({})),
        ("browser_scroll_to", json!({"ref": "ref_1"})),
        ("browser_wait", json!({"seconds": 1})),
        ("browser_tab_new", json!({})),
    ] {
        assert!(!check(name, arguments).ask, "{name}");
    }
    assert!(
        !check("browser_type", json!({"text": "secret"}))
            .summary
            .contains("secret")
    );
    assert!(tools.check("browser_click", "{}").is_err());
    assert!(
        tools
            .check("browser_click", r##"{"selector":"#a"}"##)
            .is_err()
    );
}
