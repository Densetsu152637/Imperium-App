use ::ratio::names::Source;
use ::ratio::{MemoryRegistry, PackageId, PackageName, RelPath};

use super::*;
use crate::ratio::compile;

fn hook(body: &str) -> PinnedHooks {
    let source = format!(
        "meta {{ name: \"p\", version: \"0.1.0\", description: \"review\" }}\n\
         pub const HOOKS_VERSION = 1\n\
         type Said = {{ decision: Str }}\n\
         pub harness hook_review(summary: Untrusted<Str>, required: Bool) -> Said {{ {body} }}\n"
    );
    let mut registry = MemoryRegistry::new();
    let id = PackageId::new(Source::User, PackageName::parse("p").expect("a name"));
    let entry = RelPath::parse("main.ratio").expect("a path");
    registry.set_entry(&id, entry.clone());
    registry.add_file(&id, entry, source.into_bytes());
    let program = compile(&registry, "user:p").expect("the package loads");
    PinnedHooks::new(&program, true)
}

/// The retries a report that stays the same gets.
fn retries(hooks: Option<&PinnedHooks>, needs: bool, max: u32) -> u32 {
    let mut attempt = 0;
    while attempt < 20 && review_report(hooks, "done", needs, attempt, max).retry {
        attempt += 1;
    }
    attempt
}

#[test]
fn a_hook_that_always_asks_to_retry_meets_the_engine_limit() {
    let always = hook("{ decision: \"retry\" }");
    assert_eq!(retries(Some(&always), false, 10), MAX_HOOKED_RETRIES);
    // The user's own limit still holds where it is lower.
    assert_eq!(retries(Some(&always), true, 1), 1);
}

#[test]
fn a_hook_accepts_or_stops_a_report() {
    let accept = hook("{ decision: \"accept\" }");
    assert_eq!(retries(Some(&accept), true, 2), 0);
    let stop = hook("{ decision: \"stop\" }");
    let reviewed = review_report(Some(&stop), "done", true, 0, 2);
    assert!(reviewed.stop && !reviewed.retry);
}

#[test]
fn a_hook_that_fails_or_asks_to_allow_leaves_todays_behaviour() {
    for body in ["{ decision: \"allow\" }", "raise fail(\"no\", \"no\")"] {
        let failing = hook(body);
        let reviewed = review_report(Some(&failing), "done", true, 0, 2);
        assert!(reviewed.retry && !reviewed.stop && reviewed.notice.is_some());
        assert_eq!(retries(Some(&failing), true, 5), retries(None, true, 5));
        assert_eq!(retries(Some(&failing), false, 5), 0);
    }
}
