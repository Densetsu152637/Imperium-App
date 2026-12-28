use ::ratio::frame::Location;
use ::ratio::names::Source;
use ::ratio::{Limits, MemoryRegistry, PackageId, PackageName, RelPath};

use super::*;
use crate::ratio::{ProgramError, compile};

const META: &str = "meta { name: \"p\", version: \"0.1.0\", description: \"hooks\" }\n";
const VERSION: &str = "pub const HOOKS_VERSION = 1\n";

fn package(body: &str) -> Result<Program, ProgramError> {
    let mut registry = MemoryRegistry::new();
    let id = PackageId::new(Source::User, PackageName::parse("p").expect("a name"));
    let entry = RelPath::parse("main.ratio").expect("a path");
    registry.set_entry(&id, entry.clone());
    registry.add_file(&id, entry, format!("{META}{body}").into_bytes());
    compile(&registry, "user:p")
}

fn hooks(body: &str) -> PinnedHooks {
    let program = package(&format!("{VERSION}{body}")).expect("the package loads");
    PinnedHooks::new(&program, true)
}

fn tool_hook(body: &str) -> String {
    format!(
        "pub harness hook_tool(tool: Untrusted<Str>, arguments: Untrusted<Str>) -> Str {{\n  {body}\n}}\n"
    )
}

const BOUNDS: [&str; 1] = ["local-small"];

fn spawn_of(hooks: &dyn ProfileHook) -> Hooked<SpawnChoice> {
    let models = BOUNDS.map(str::to_owned);
    hooks.spawn(
        SpawnRequest {
            task: "read",
            role: "leaf",
            requested: "",
            model: "local-small",
            location: Location::Local,
            tokens: 100,
        },
        SpawnBounds {
            models: &models,
            location: Location::Local,
            tokens: Some(500),
        },
    )
}

#[test]
fn a_package_without_hooks_keeps_every_engine_default() {
    let program = package("pub const X = 1\n").expect("loads");
    assert!(program.hooks.defined().is_empty() && program.hooks.notices.is_empty());
    let pinned = PinnedHooks::new(&program, true);
    assert_eq!(
        pinned.tool("shell", "{}"),
        EngineDefaults.tool("shell", "{}")
    );
    assert_eq!(pinned.compact(10, 100), Hooked::default());
    assert_eq!(
        pinned.review("diff", true),
        EngineDefaults.review("diff", true)
    );
    assert_eq!(spawn_of(&pinned), Hooked::default());
}

#[test]
fn a_hook_narrows_and_never_allows() {
    let deny = hooks(&tool_hook("\"deny\""));
    assert_eq!(deny.tool("shell", "{}").value, ToolVerdict::Deny);
    let keep = hooks(&tool_hook("\"keep\"")).tool("shell", "{}").value;
    // What the floor denies stays denied whatever the hook says.
    assert!(!keep.narrow(false));
    assert!(keep.narrow(true));
    assert!(!ToolVerdict::Hide.narrow(true));
    // There is no allow: asking for it is a wrong shape, which denies.
    let allow = hooks(&tool_hook("\"allow\"")).tool("shell", "{}");
    assert_eq!(allow.value, ToolVerdict::Deny);
    assert!(!allow.value.narrow(false) && allow.notice.is_some());
}

#[test]
fn a_failing_tool_hook_denies_with_a_notice() {
    let failures = [
        hooks(&tool_hook("raise fail(\"no\", \"secret-text\")")),
        hooks(&tool_hook("\"keep\"")).with_limits(HookLimits {
            timeout: Duration::ZERO,
            ..HookLimits::default()
        }),
        hooks(&tool_hook("\"keep\"")).with_limits(HookLimits {
            interpreter: Limits {
                steps: 0,
                ..HookLimits::default().interpreter
            },
            ..HookLimits::default()
        }),
        hooks(&tool_hook("\"maybe\"")),
    ];
    for hooks in failures {
        let answered = hooks.tool("shell", "secret-argument");
        assert_eq!(answered.value, ToolVerdict::Deny);
        let notice = answered.notice.expect("a notice");
        assert!(!notice.contains("secret"), "{notice}");
    }
}

#[test]
fn another_failing_hook_leaves_the_default_with_a_notice() {
    let failing = hooks(concat!(
        "pub harness hook_compact(tokens: Int, window: Int) -> Int { tokens }\n",
        "pub harness hook_review(summary: Untrusted<Str>, required: Bool) -> Str { \"no\" }\n",
        "pub harness hook_spawn(task: Untrusted<Str>, model: Untrusted<Str>, ",
        "location: Untrusted<Str>, tokens: Int, role: Untrusted<Str>, ",
        "requested: Untrusted<Str>) -> Int { raise fail(\"no\", \"no\") }\n",
    ));
    let compact = failing.compact(10, 100);
    assert_eq!(compact.value, CompactChoice::default());
    assert!(compact.notice.is_some());
    let review = failing.review("diff", true);
    assert!(review.value.require && review.notice.is_some());
    let spawn = spawn_of(&failing);
    assert_eq!(spawn.value, SpawnChoice::default());
    assert!(spawn.notice.is_some());
}

#[test]
fn a_hook_with_an_effect_does_not_load() {
    let direct = tool_hook("let n = session.info().max_steps\n  \"keep\"");
    let through = format!(
        "fn steps() -> Int {{ session.info().max_steps }}\n{}",
        tool_hook("let n = steps()\n  \"keep\"")
    );
    for body in [direct, through] {
        let refused = package(&format!("{VERSION}{body}")).expect_err("refused");
        assert!(refused.problems.contains("hook"), "{refused}");
    }
}

#[test]
fn hooks_are_versioned_and_unknown_names_are_noticed() {
    assert!(package(&tool_hook("\"keep\"")).is_err());
    let newer = format!("pub const HOOKS_VERSION = 2\n{}", tool_hook("\"keep\""));
    assert!(package(&newer).is_err());
    let program = package("pub harness hook_dance(x: Int) -> Int { x }\n").expect("loads");
    assert!(program.hooks.defined().is_empty());
    assert_eq!(program.hooks.notices.len(), 1);
}

#[test]
fn a_spawn_hook_stays_within_what_the_agent_may_ask_for() {
    let spawn = |model: &str, location: &str, tokens: u64| {
        spawn_of(&hooks(&format!(
            "type Pick = {{ model: Str, location: Str, tokens: Int }}\n\
             pub harness hook_spawn(task: Untrusted<Str>, model: Untrusted<Str>, \
             location: Untrusted<Str>, tokens: Int, role: Untrusted<Str>, \
             requested: Untrusted<Str>) -> Pick {{\n  \
             {{ model: \"{model}\", location: \"{location}\", tokens: {tokens} }}\n}}\n"
        )))
    };
    let wide = spawn("cloud-large", "cloud", 9000);
    assert_eq!(
        wide.value,
        SpawnChoice {
            refused: false,
            model: None,
            location: None,
            tokens: Some(500),
        }
    );
    assert!(wide.notice.is_some());
    let within = spawn("local-small", "local", 50);
    assert_eq!(within.value.model.as_deref(), Some("local-small"));
    assert_eq!(within.value.location, Some(Location::Local));
    assert_eq!(within.value.tokens, Some(50));
    assert!(within.notice.is_none());
}

#[test]
fn ratio_disabled_turns_every_hook_off() {
    let program = package(&format!("{VERSION}{}", tool_hook("\"deny\""))).expect("loads");
    let off = PinnedHooks::new(&program, false);
    assert_eq!(off.tool("shell", "{}"), Hooked::default());
}

#[test]
fn a_spawn_hook_refuses_and_has_no_way_to_allow() {
    let spawn = |answer: &str| {
        spawn_of(&hooks(&format!(
            "pub harness hook_spawn(task: Untrusted<Str>, model: Untrusted<Str>, \
             location: Untrusted<Str>, tokens: Int, role: Untrusted<Str>, \
             requested: Untrusted<Str>) -> Json {{\n  json.parse(r\"\"\"{answer}\"\"\")\n}}\n"
        )))
    };
    assert!(spawn(r#"{"refuse": true}"#).value.refused);
    // An answer that claims to permit something is no answer: the engine's default stands.
    let allow = spawn(r#"{"allow": true}"#);
    assert_eq!(allow.value, SpawnChoice::default());
    assert!(allow.notice.is_some());
}

#[test]
fn a_compaction_hook_answers_only_when_within_range_and_holds_no_tool() {
    let at = |body: &str| {
        hooks(&format!(
            "type At = {{ at_tokens: Int }}\n\
             pub harness hook_compact(tokens: Int, window: Int) -> At {{ {body} }}\n"
        ))
        .compact(10, 100)
    };
    assert_eq!(at("{ at_tokens: 60 }").value.at_tokens, Some(60));
    for out in ["{ at_tokens: 0 }", "{ at_tokens: 101 }"] {
        let answered = at(out);
        assert_eq!(answered.value, CompactChoice::default());
        assert!(answered.notice.is_some());
    }
    // A hook that uses a tool is not loaded, so nothing it asks for is ever decided.
    let acting = format!(
        "{VERSION}pub harness hook_compact(tokens: Int, window: Int) -> Int {{\n  \
         let n = session.info().max_steps\n  tokens\n}}\n"
    );
    assert!(package(&acting).is_err());
}

#[test]
fn a_tool_hook_that_asks_to_allow_denies_and_the_floor_stands() {
    let allowing = hooks(&tool_hook("\"allow\""));
    let answered = allowing.tool("shell", "{}");
    assert_eq!(answered.value, ToolVerdict::Deny);
    assert!(!answered.value.narrow(false) && answered.notice.is_some());
}
