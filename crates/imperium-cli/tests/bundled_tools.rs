//! The tools in the bundled Doctrine pack run with Node from a copy of the pack alone, without
//! network. Node is required: these tests fail, not skip, when it is missing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Loaded before a tool: any attempt to open a connection, resolve a name, send a datagram or
/// start a program ends the process with `BLOCKED`, so a tool cannot catch it and carry on.
const GUARD: &str = r#"
const net = require('node:net');
const dns = require('node:dns');
const dgram = require('node:dgram');
const childProcess = require('node:child_process');
const { syncBuiltinESMExports } = require('node:module');

const blocked = (what) => function () {
  process.stderr.write(`offline-guard: ${what}\n`);
  process.exit(97);
};
net.Socket.prototype.connect = blocked('connect');
for (const target of [dns, dns.promises, dns.Resolver.prototype, dns.promises.Resolver.prototype]) {
  for (const name of Object.getOwnPropertyNames(target)) {
    if (/^(lookup|resolve|reverse)/.test(name)) target[name] = blocked('dns');
  }
}
dgram.Socket.prototype.send = blocked('datagram');
dgram.Socket.prototype.connect = blocked('datagram');
for (const name of ['spawn', 'spawnSync', 'exec', 'execSync', 'execFile', 'execFileSync', 'fork']) {
  childProcess[name] = blocked('program');
}
syncBuiltinESMExports();
"#;

const BLOCKED: i32 = 97;

struct Pack {
    /// Removes the copy when dropped.
    _dir: tempfile::TempDir,
    work: PathBuf,
    guard: PathBuf,
}

impl Pack {
    /// A copy of the bundled pack, so a tool that reached outside it would not find its files.
    fn new() -> Self {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policy/imperium-doctrine");
        let dir = tempfile::tempdir().unwrap();
        // usage-report.mjs does nothing when started through a symbolic link, as macOS's
        // temporary folder is. Windows paths stay as they are: Node refuses the canonical form.
        let work = if cfg!(unix) {
            dir.path().canonicalize().unwrap()
        } else {
            dir.path().to_path_buf()
        };
        copy_tree(&source, &work.join("pack"));
        let guard = work.join("offline-guard.cjs");
        fs::write(&guard, GUARD).unwrap();
        Self {
            _dir: dir,
            work,
            guard,
        }
    }

    fn work(&self) -> &Path {
        &self.work
    }

    fn node(&self) -> Command {
        let mut command = Command::new("node");
        command
            .current_dir(self.work())
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .env_remove("DOCTRINE_PLAN_DIR")
            .env_remove("DOCTRINE_PLAN_NOW")
            .env_remove("DOCTRINE_PLAN_LOCK_WAIT_MS")
            .arg("--require")
            .arg(&self.guard);
        command
    }

    fn run(&self, tool: &str, args: &[&str]) -> Output {
        self.node()
            .arg(self.work().join("pack/scripts").join(tool))
            .args(args)
            .output()
            .expect("run node; the bundled tools need it on PATH")
    }

    /// Runs a tool that has to succeed and returns what it printed.
    fn ok(&self, tool: &str, args: &[&str]) -> String {
        let output = self.run(tool, args);
        assert!(
            output.status.success(),
            "{tool} {args:?}: {}\n{}{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn the_offline_guard_stops_the_network() {
    let pack = Pack::new();
    for script in [
        "require('node:net').connect(80, '192.0.2.1')",
        "fetch('http://192.0.2.1/').catch(() => {})",
        "require('node:dns').lookup('example.invalid', () => {})",
        "import('node:dns').then(({ resolve4 }) => resolve4('example.invalid', () => {}))",
    ] {
        let output = pack
            .node()
            .args(["-e", script])
            .output()
            .expect("run node; the bundled tools need it on PATH");
        assert_eq!(output.status.code(), Some(BLOCKED), "{script}");
    }
}

#[test]
fn the_plan_tool_runs_a_plan_offline() {
    let pack = Pack::new();
    let plan = pack.work().join("plan");
    let plan = plan.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut all = args.to_vec();
        all.extend(["--plan", plan]);
        pack.ok("plan.mjs", &all)
    };

    run(&["init", "--title", "Fixture"]);
    run(&["add", "N-1", "--title", "First"]);
    run(&["add", "N-2", "--title", "Second", "--depends", "N-1"]);
    run(&["check"]);
    let ready: serde_json::Value = serde_json::from_str(&run(&["ready", "--json"])).unwrap();
    assert_eq!(ready, serde_json::json!(["N-1"]));
    run(&["render"]);
    assert!(Path::new(plan).join("render/plan.md").is_file());
}

#[test]
fn the_usage_report_runs_offline() {
    let pack = Pack::new();
    let help = pack.ok("usage-report.mjs", &["--help"]);
    assert!(
        help.contains("usage: node tools/usage-report.mjs"),
        "{help}"
    );

    let session = pack.work().join("session.jsonl");
    let record = serde_json::json!({
        "type": "assistant",
        "uuid": "u1",
        "timestamp": "2026-01-01T00:00:00Z",
        "message": {
            "id": "m1",
            "model": "fixture",
            "content": [],
            "usage": {
                "input_tokens": 5,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
                "output_tokens": 7,
            },
        },
    });
    fs::write(&session, format!("{record}\n")).unwrap();
    let report = pack.ok("usage-report.mjs", &[session.to_str().unwrap(), "--json"]);
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert!(report["unknownShapes"].is_object(), "{report}");
}

#[test]
fn the_changelog_assembler_runs_offline() {
    let pack = Pack::new();
    let project = pack.work().join("project");
    fs::create_dir_all(project.join("changelog.d")).unwrap();
    let fragment = project.join("changelog.d/fixture-node.md");
    fs::write(&fragment, "---\nsection: Added\n---\n- A fixture entry.\n").unwrap();

    let printed = pack.ok(
        "changelog-assemble.mjs",
        &["--version", "9.9.9", "--root", project.to_str().unwrap()],
    );
    let printed: serde_json::Value = serde_json::from_str(&printed).unwrap();
    assert_eq!(printed["count"], 1, "{printed}");
    let changelog = fs::read_to_string(project.join("CHANGELOG-9.9.md")).unwrap();
    assert!(changelog.contains("- A fixture entry."), "{changelog}");
    assert!(!fragment.exists());
}
