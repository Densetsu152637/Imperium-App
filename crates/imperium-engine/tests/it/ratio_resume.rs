//! RH-16: a daemon killed in the middle of a harness turn goes on with it from its tape, runs no
//! tool call twice and tells the call that was running as interrupted.

use crate::common::until;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use imperium_api::{ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec};
use imperium_engine::ratio::{
    Harness, HarnessTurn, HarnessWatch, Keys, MemoryJournal, Program, compile,
};
use imperium_engine::{Session, SessionConfig, SessionOptions};
use imperium_policy::permissions::{Permissions, Secrecy, SharedRules};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use imperium_tools::Workspace;
use ratio::frame::Card;
use ratio::{MemoryRegistry, PackageId, RelPath, Source};
use serde_json::json;
use tokio::runtime::Runtime;

/// `mark` returns at once; `held` never does.
#[derive(Debug, Default)]
struct Tools {
    marks: AtomicUsize,
    held: AtomicUsize,
}

impl ToolProvider for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        ["mark", "held"]
            .map(|name| ToolSpec {
                name: name.into(),
                description: "A test tool.".into(),
                parameters: json!({"type": "object"}),
            })
            .into()
    }

    fn handles(&self, name: &str) -> bool {
        ["mark", "held"].contains(&name)
    }

    fn check(&self, name: &str, _arguments: &str) -> Result<ToolCheck, String> {
        Ok(ToolCheck {
            summary: name.into(),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        name: &'a str,
        _arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            if name == "held" {
                self.held.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
            self.marks.fetch_add(1, Ordering::SeqCst);
            Ok("ran".to_string())
        })
    }
}

#[derive(Debug)]
struct Watch(Option<PathBuf>);

impl HarnessWatch for Watch {
    fn turn(&self, _turn: &HarnessTurn) {}

    fn resume_tape(&self) -> Option<PathBuf> {
        self.0.clone()
    }
}

fn program() -> Program {
    let source = r#"meta { name: "resume_probe", version: "0.1.0", description: "Two tool calls" }

@turn
pub harness turn(turn: Turn) -> Reply
  with { context: main }
{
  let first = result(|| tools.call_tool("mark", json.encode({})))
  let second = result(|| tools.call_tool("held", json.encode({})))
  let said = match second {
    Ok { value } => "ok: {value.text}",
    Err { error } => "err: {text.show(error)}",
  }
  { text: said, status: ReplyStatus.done }
}
"#;
    let mut reg = MemoryRegistry::new();
    let pkg = PackageId::new(
        Source::User,
        ratio::PackageName::parse("resume_probe").expect("a package name"),
    );
    let rel = RelPath::parse("main.ratio").unwrap();
    reg.set_entry(&pkg, rel.clone());
    reg.add_file(&pkg, rel, source.as_bytes().to_vec());
    compile(&reg, "user:resume_probe").expect("the probe compiles")
}

struct World {
    /// `ratio.secrets` on.
    secrets: bool,
    tools: Arc<Tools>,
    dir: tempfile::TempDir,
}

impl World {
    fn tape(&self) -> PathBuf {
        self.dir.path().join(".sessions/resume.jsonl")
    }

    /// A session with `ratio.resume` on (`on`) or off.
    fn start(&self, resume: bool, on: bool) -> Session {
        let harness = Harness {
            program: program(),
            source: "user".into(),
            aliases: [("princeps".to_owned(), None)].into(),
            settings: Default::default(),
            headless: false,
            cost_cap: None,
            token_cap: None,
            card: Card {
                max_output: Some(4000),
                window: Some(32_768),
                prices: None,
                local: false,
                structured: ratio::host::Structured::None,
                logprobs: false,
                thinking_cap: false,
                reasoning_stream: false,
            },
            watch: Some(Arc::new(Watch(on.then(|| self.tape())))),
            keys: Keys::derive(&[7; 32]),
            journal: Arc::new(MemoryJournal::default()),
            tape: None,
            store: Arc::default(),
            limits: ratio::Limits::default(),
        };
        let mut workspace = Workspace::new(self.dir.path()).unwrap();
        if self.secrets {
            let root = self.dir.path().display().to_string();
            let permissions = Permissions::new(SharedRules::default(), SharedRules::default())
                .with_secrecy(Secrecy::new(&[".env".to_owned()], &[root], None, true));
            workspace = workspace.with_permissions(permissions);
        }
        let config = SessionConfig {
            model: Some(crate::common::openai_model(
                "m",
                "http://127.0.0.1:9/v1".into(),
            )),
            resume,
            tools: vec![Arc::clone(&self.tools) as Arc<dyn ToolProvider>],
            ..crate::common::session_config(
                "s".into(),
                workspace,
                self.dir.path().join(".sessions/s.jsonl"),
            )
        };
        let options = SessionOptions {
            ratio_harness: Some(Arc::new(harness)),
            ..SessionOptions::default()
        };
        Session::spawn_with(config, options).unwrap()
    }
}

fn runtime() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// Runs a turn up to the held call and kills the daemon there.
fn killed_mid_turn(world: &World, on: bool) {
    let daemon = runtime();
    let session = daemon.block_on(async {
        let session = world.start(false, on);
        session.send("go".into()).unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            while world.tools.held.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the held call starts");
        session
    });
    daemon.shutdown_timeout(Duration::from_secs(10));
    drop(session);
}

fn world() -> World {
    World {
        secrets: false,
        tools: Arc::default(),
        dir: tempfile::tempdir().unwrap(),
    }
}

#[test]
fn a_killed_turn_is_finished_and_runs_no_call_twice() {
    let world = world();
    killed_mid_turn(&world, true);
    assert!(world.tape().exists());
    runtime().block_on(async {
        let session = world.start(true, true);
        let (past, mut events) = session.subscribe_with_history();
        let ended = |event: &SessionEvent| {
            matches!(
                event,
                SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
            )
        };
        let past_end = past.into_iter().map(|sent| sent.event).find(|e| ended(e));
        let end = match past_end {
            Some(end) => end,
            None => {
                let seen = until(&mut events, ROOT_AGENT, ended).await;
                seen.into_iter().next_back().expect("the turn ends").event
            }
        };
        assert!(matches!(end, SessionEvent::TurnCompleted { .. }), "{end:?}");
    });
    assert_eq!(world.tools.marks.load(Ordering::SeqCst), 1);
    assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);
    assert!(!world.tape().exists());
}

/// With secrecy labels on a tape could not be continued, so none is written.
#[test]
fn with_secrets_on_no_resume_tape_is_written() {
    let mut world = world();
    world.secrets = true;
    killed_mid_turn(&world, true);
    assert!(!world.tape().exists());
}

#[test]
fn with_resume_off_nothing_is_written_or_run_again() {
    let world = world();
    killed_mid_turn(&world, false);
    assert!(!world.tape().exists());
    runtime().block_on(async {
        let _session = world.start(true, false);
        tokio::time::sleep(Duration::from_millis(500)).await;
    });
    assert_eq!(world.tools.marks.load(Ordering::SeqCst), 1);
    assert_eq!(world.tools.held.load(Ordering::SeqCst), 1);
}
