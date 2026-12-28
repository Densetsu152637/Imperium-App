use super::*;

/// A host the fixture made, as the suite holds it and as it is.
type Made = (Arc<dyn Host>, Arc<RatioHost>);

struct ImperiumFixture {
    runtime: tokio::runtime::Runtime,
    made: Mutex<Vec<Made>>,
}

impl ImperiumFixture {
    fn concrete(&self, host: &Arc<dyn Host>) -> Arc<RatioHost> {
        lock(&self.made)
            .iter()
            .find(|(d, _)| Arc::ptr_eq(d, host))
            .map(|(_, c)| Arc::clone(c))
            .expect("a host this fixture made")
    }
}

pub(super) fn call(tool: &str, builtin: &str) -> ToolInvocation {
    ToolInvocation {
        tool: Arc::from(tool),
        builtin: Arc::from(builtin),
        args: Vec::new(),
        secret: false,
        in_defer: false,
    }
}

/// The fixture's tools, run as a dispatcher runs a session's: `slow_read` and `slow_remote`
/// take five seconds, `never_drain` never ends, `needs_approval` waits for the desk's answer
/// (its pending request registered with the call's gate), and every other tool answers at once.
/// Each marks its gate started right before it runs, and runs nothing when that fails.
#[derive(Debug)]
pub(super) struct FixtureTools;

impl Dispatcher for FixtureTools {
    fn dispatch(&self, call: DispatchCall) -> DispatchFuture {
        // The request is queued when the call is made, before its future is polled.
        let pending = (call.name == "needs_approval").then(|| {
            let (id, answer) = call.desk.ask("tool", "needs_approval".to_owned());
            let desk = Arc::clone(&call.desk);
            call.gate.on_withdraw(move || {
                desk.take_back(id);
            });
            answer
        });
        Box::pin(async move {
            let ran = |text: &str| Dispatched {
                text: text.to_owned(),
                outcome: CallOutcome::Ok,
            };
            if let Some(answer) = pending {
                let approved = answer.await.is_ok_and(|a| a.approve);
                if !approved {
                    return Dispatched {
                        text: "The user denied this action.".to_owned(),
                        outcome: CallOutcome::Denied(DeniedBy::User),
                    };
                }
            }
            if !call.gate.start() {
                return Dispatched {
                    text: "withdrawn".to_owned(),
                    outcome: CallOutcome::Failed,
                };
            }
            match call.name.as_str() {
                "slow_read" | "slow_remote" => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    ran("slow")
                }
                "never_drain" => std::future::pending().await,
                _ => ran("done"),
            }
        })
    }
}

/// The fixture's class table: the user's configuration classes its tools.
fn fixture_classes() -> ClassTable {
    ClassTable::default()
        .with("slow_read", ratio::host::ToolClass::abort(false))
        .read_only_mcp("slow_remote")
        .with(
            "never_drain",
            ratio::host::ToolClass::drain(Duration::from_secs(2)),
        )
}

impl Fixture for ImperiumFixture {
    fn host(&self, scope: &Scope) -> Arc<dyn Host> {
        let (client, _) = scripted(|_| "hello".to_owned());
        let hosted = Card {
            prices: Some(Prices {
                input: 0,
                output: 0,
            }),
            local: false,
            ..local_card()
        };
        let mut config = HostConfig::new(self.runtime.handle().clone(), scope.clone());
        config.models = vec![entry("hosted", client, Location::Cloud, hosted)];
        config.headless = true;
        config.dispatcher = Some(Arc::new(FixtureTools));
        config.classes = fixture_classes();
        let concrete = RatioHost::new(config);
        let host: Arc<dyn Host> = concrete.clone();
        lock(&self.made).push((Arc::clone(&host), concrete));
        host
    }

    fn calls(&self) -> Calls {
        Calls {
            network: call("web_fetch", "tools.web_fetch"),
            command: call("run_command", "tools.run_command"),
            write: call("write_file", "tools.write_file"),
            mcp: call("mcp__srv__t", "tools.mcp_call"),
            any_tool: call("read_file", "tools.call_tool"),
            slow_abort: call("slow_read", "tools.call_tool"),
            slow_remote: call("slow_remote", "tools.call_tool"),
            never_drain: call("never_drain", "tools.call_tool"),
            needs_approval: call("needs_approval", "tools.call_tool"),
        }
    }

    fn tool_table(&self, host: &Arc<dyn Host>) -> Vec<String> {
        self.concrete(host).classes().names()
    }

    fn answer_approval(&self, host: &Arc<dyn Host>, approve: bool, for_session: bool) -> bool {
        self.concrete(host).desk().respond_last(Answer {
            approve,
            for_session,
            text: None,
        })
    }

    fn remembered(&self, _host: &Arc<dyn Host>) -> (bool, bool) {
        (false, false)
    }

    fn stop_session(&self, host: &Arc<dyn Host>) {
        self.concrete(host).stop_session();
    }

    fn hosted_model(&self) -> ModelRef {
        ModelRef(Arc::from("hosted"))
    }

    fn loaded_harness(&self, host: &Arc<dyn Host>) -> FrameOrigin {
        let origin = FrameOrigin::Harness {
            package: Arc::from("app"),
            entry_hash: [0x11; 32],
            key: Arc::from("main.ratio::h"),
        };
        self.concrete(host)
            .load_packages([(Arc::from("app"), [0x11; 32])], [origin.clone()], []);
        origin
    }

    fn loaded_block(&self, host: &Arc<dyn Host>) -> ([u8; 32], u32) {
        let site = ([0x11; 32], 7);
        self.concrete(host).load_packages([], [], [site]);
        site
    }

    fn started_entry(&self, host: &Arc<dyn Host>) -> FrameOrigin {
        let origin = FrameOrigin::Entry {
            package: Arc::from("app"),
            entry_hash: [0x11; 32],
            key: Arc::from("main.ratio::turn_entry"),
        };
        self.concrete(host).start_entry(origin.clone());
        origin
    }
}

/// Ratio's whole contract suite (`ratio::host_tests::run_all`) against `RatioHost`: the frame
/// cases (a child wider than Imperium's record of its parent in any dimension is refused, also
/// when the parent context was forged wider, and a forged kind is refused), every secrecy sink
/// through the raw trait, the cancellation cases (the class table bounded, abort acknowledged,
/// a remote abort abandoned, a drain failed at its bound, deadlines, withdrawal and a late
/// answer discarded, an answer that starts the call, a session stop draining), the script
/// operations and the decoding cases.
#[test]
fn contract_all() {
    ratio::host_tests::run_all(&ImperiumFixture {
        runtime: runtime(),
        made: Mutex::new(Vec::new()),
    });
}
