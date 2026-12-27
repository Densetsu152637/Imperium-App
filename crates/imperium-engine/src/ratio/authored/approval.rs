//! What the user let run at the caller tier (Ratio chapter 07, "Caller-tier approval"): one
//! version of a package, by its closure hash, at one authority. A changed closure is another hash
//! and an authority wider in any way is another authority, so either is asked about again; a
//! narrower authority is not.

use std::collections::BTreeSet;
use std::sync::Mutex;

use ::ratio::frame::{Mode, Paths, Scope, ToolPat};
use imperium_api::PermissionMode;
use imperium_protocol::session::HarnessAuthority;

use super::super::{lock, within_caller};

/// The authority a run would have: its scope, the session's permission mode and the folders open
/// to the agent's tools, which the scope alone does not say.
#[derive(Debug, Clone)]
pub(crate) struct Authority {
    scope: Scope,
    folders: BTreeSet<String>,
}

impl Authority {
    /// The authority of a run in `scope`, in a session in `mode` whose tools reach `folders`.
    pub(crate) fn new(scope: &Scope, mode: PermissionMode, folders: BTreeSet<String>) -> Authority {
        // A mode ratio has no name for (`dont_ask`) is the narrowest, never the widest.
        let mode = Mode::named(mode.as_str()).unwrap_or(Mode::Plan);
        Authority {
            scope: Scope {
                mode: scope.mode.meet(mode),
                ..scope.clone()
            },
            folders,
        }
    }

    /// The scope of a run with this authority. It holds the run to the mode shown, also once the
    /// session is in a more permissive one.
    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }

    /// Whether `wanted` is no wider than this in any dimension.
    pub(crate) fn covers(&self, wanted: &Authority) -> bool {
        wanted.folders.is_subset(&self.folders) && within_caller(&self.scope, &wanted.scope).is_ok()
    }

    /// The authority as the user and the session's record are shown it.
    pub(crate) fn shown(&self) -> HarnessAuthority {
        HarnessAuthority {
            tools: self.scope.tools.iter().map(ToolPat::to_string).collect(),
            mode: self.scope.mode.name().to_owned(),
            folders: match &self.scope.paths {
                Paths::Any => self.folders.iter().cloned().collect(),
                Paths::Within(folders) => folders.iter().map(ToString::to_string).collect(),
            },
            tokens: self.scope.budget.tokens,
            // The cap is in micro-units of money.
            cost_usd: self.scope.budget.cost.map(|cost| cost as f64 / 1_000_000.0),
        }
    }
}

/// The versions the user let run for the session, each with the authority they were shown.
#[derive(Debug, Default)]
pub(crate) struct Approvals(Mutex<Vec<(String, Authority)>>);

impl Approvals {
    /// Whether the user let `closure_hash` run with `wanted`, or with more.
    pub(crate) fn covers(&self, closure_hash: &str, wanted: &Authority) -> bool {
        lock(&self.0)
            .iter()
            .any(|(hash, given)| hash == closure_hash && given.covers(wanted))
    }

    /// The user let `closure_hash` run with `authority` for the rest of the session.
    pub(crate) fn grant(&self, closure_hash: &str, authority: Authority) {
        lock(&self.0).push((closure_hash.to_owned(), authority));
    }
}

#[cfg(test)]
mod tests {
    use ::ratio::frame::{Folder, SeesItem, ToolSet};

    use super::*;

    fn folders(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn scope(tools: &[&str]) -> Scope {
        let mut scope = Scope::session();
        scope.tools = ToolSet::of(tools.iter().filter_map(|tool| ToolPat::parse(tool)));
        scope.sees = ::ratio::frame::Sees::NONE;
        scope.budget.tokens = Some(1_000);
        scope
    }

    fn authority(scope: &Scope) -> Authority {
        Authority::new(scope, PermissionMode::Default, folders(&["/work"]))
    }

    #[test]
    fn a_dont_ask_session_never_approves_a_wider_mode() {
        let own = scope(&["read_file"]);
        let given = Authority::new(&own, PermissionMode::DontAsk, folders(&["/work"]));
        assert_eq!(given.scope().mode, Mode::Plan);
        assert!(!given.covers(&authority(&own)));
    }

    #[test]
    fn an_approval_is_for_one_closure_hash() {
        let approvals = Approvals::default();
        let given = authority(&scope(&["read_file"]));
        assert!(!approvals.covers("one", &given));
        approvals.grant("one", given.clone());
        assert!(approvals.covers("one", &given));
        assert!(!approvals.covers("two", &given), "a changed version asks");
    }

    #[test]
    fn a_run_is_held_to_the_mode_that_was_shown() {
        let mut own = scope(&["read_file"]);
        assert_eq!(own.mode, Mode::Full, "an agent's own scope sets no limit");
        assert_eq!(authority(&own).scope().mode, Mode::Default);
        assert_eq!(authority(&own).shown().mode, "default");
        own.mode = Mode::Plan;
        assert_eq!(authority(&own).scope().mode, Mode::Plan, "never widened");
    }

    #[test]
    fn a_wider_authority_asks_again_and_a_narrower_one_does_not() {
        let approvals = Approvals::default();
        let base = scope(&["read_file", "write_file"]);
        approvals.grant("h", authority(&base));
        let with = |change: &dyn Fn(&mut Scope)| {
            let mut changed = base.clone();
            change(&mut changed);
            authority(&changed)
        };
        for (what, wider) in [
            (
                "a tool more",
                with(&|s| s.tools = scope(&["read_file", "write_file", "web_fetch"]).tools),
            ),
            ("a larger budget", with(&|s| s.budget.tokens = Some(1_001))),
            ("no budget", with(&|s| s.budget.tokens = None)),
            (
                "something seen",
                with(&|s| s.sees = s.sees.with(SeesItem::ALL[0])),
            ),
            (
                "a more permissive mode",
                Authority::new(&base, PermissionMode::Full, folders(&["/work"])),
            ),
            (
                "a folder more",
                Authority::new(
                    &base,
                    PermissionMode::Default,
                    folders(&["/work", "/other"]),
                ),
            ),
        ] {
            assert!(!approvals.covers("h", &wider), "{what}");
        }
        for (what, narrower) in [
            (
                "a tool less",
                with(&|s| s.tools = scope(&["read_file"]).tools),
            ),
            ("a smaller budget", with(&|s| s.budget.tokens = Some(10))),
            (
                "a folder of its own",
                with(&|s| {
                    s.paths = Paths::Within([Folder::parse("/work/a").unwrap()].into());
                }),
            ),
            ("a deeper frame", with(&|s| s.depth += 1)),
            (
                "a stricter mode",
                Authority::new(&base, PermissionMode::Plan, folders(&["/work"])),
            ),
            (
                "a folder less",
                Authority::new(&base, PermissionMode::Default, folders(&[])),
            ),
        ] {
            assert!(approvals.covers("h", &narrower), "{what}");
        }
    }
}
