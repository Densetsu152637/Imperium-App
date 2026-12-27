//! The `cas` tool: exact algebra and calculus by the pinned CAS package, run by the base
//! interpreter of the calculator's own environment inside [`crate::confine`].
//!
//! One call is one launch with one calculation. The command always says which confinement it is
//! in (`--outer`), so it never runs its standalone mode. The tool is offered only after one
//! `status` run inside the confinement reported every protection.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use imperium_api::{StartFuture, ToolCheck, ToolContext, ToolFuture, ToolProvider, ToolSpec};
use serde_json::{Value, json};

use crate::confine::{self, Launch, Profile};
use crate::{CapClass, CapScope, RunSpec, ToolError, run_capped};

/// The schema table of the eleven functions: the output of `imperium_cas functions --json` of the
/// pinned copy, which CI compares with it.
const FUNCTIONS: &str = include_str!("cas_functions.json");
/// The whole call's deadline, above the calculation's own limit and the interpreter's start.
const TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_CHARS: usize = 100_000;

/// The `--outer` name of this system's confinement.
const OUTER: &str = if cfg!(target_os = "linux") {
    "bwrap"
} else if cfg!(target_os = "macos") {
    "seatbelt"
} else {
    "broker"
};

/// The arguments of the interpreter for `command` (`run` or `status`).
fn arguments(command: &str) -> Vec<OsString> {
    [
        "-I",
        "-B",
        "-m",
        "imperium_cas",
        command,
        "--json",
        "--outer",
        OUTER,
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

fn functions() -> Vec<Value> {
    serde_json::from_str::<Value>(FUNCTIONS)
        .ok()
        .and_then(|table| table["functions"].as_array().cloned())
        .unwrap_or_default()
}

/// The request of one calculation, or why the call's arguments are refused.
fn request(arguments: &str) -> Result<(String, Vec<u8>), String> {
    let call: Value = serde_json::from_str(arguments)
        .map_err(|error| format!("the arguments are not JSON: {error}"))?;
    let function = call["function"].as_str().unwrap_or_default();
    if !functions().iter().any(|entry| entry["name"] == function) {
        return Err("`function` must be one of the listed functions".into());
    }
    if !call["args"].is_object() {
        return Err("`args` must be an object".into());
    }
    let body = json!({
        "schema": "cas-request/1",
        "calculations": [{"id": "1", "function": function, "args": call["args"]}],
    });
    Ok((function.to_owned(), body.to_string().into_bytes()))
}

/// What a finished run means. 0 and 10 are results; nothing else of its output is passed on but
/// the command's own messages, which never repeat the request.
fn outcome(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    let text = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .chars()
            .take(OUTPUT_CHARS)
            .collect::<String>()
    };
    match code {
        Some(0 | 10) => Ok(text(stdout)),
        Some(2 | 4) => Err(text(stderr).trim().chars().take(400).collect()),
        Some(code) => Err(format!("the calculator ended with status {code}")),
        None => Err("limit: the calculator was stopped".into()),
    }
}

/// The maths tool of one session over a set-up environment.
#[derive(Debug)]
pub struct CasTool {
    dir: PathBuf,
    python: PathBuf,
    temp: PathBuf,
    session: Option<String>,
    launcher: Option<PathBuf>,
    ready: AtomicBool,
}

impl CasTool {
    /// A tool over the environment folder `dir` with its base interpreter `python`; `temp` is a
    /// private temporary folder outside it. Offered once [`ToolProvider::start`] has passed.
    pub fn new(
        dir: impl Into<PathBuf>,
        python: impl Into<PathBuf>,
        temp: impl Into<PathBuf>,
        session: Option<String>,
    ) -> Self {
        CasTool {
            dir: dir.into(),
            python: python.into(),
            temp: temp.into(),
            session,
            launcher: None,
            ready: AtomicBool::new(false),
        }
    }

    /// On Windows, the program whose `confine` command builds the sandbox, when it is not the
    /// running one.
    #[must_use]
    pub fn with_launcher(mut self, launcher: impl Into<PathBuf>) -> Self {
        self.launcher = Some(launcher.into());
        self
    }

    fn launch(&self, command: &str) -> Result<Launch, String> {
        std::fs::create_dir_all(&self.temp).map_err(|error| error.to_string())?;
        let profile = Profile::new(&self.dir, &self.temp);
        // The profile resolves links, so the program is named under the resolved root.
        let python = match self.python.strip_prefix(&self.dir) {
            Ok(relative) => profile.root().join(relative),
            Err(_) => self.python.clone(),
        };
        self.build(&profile, &python, arguments(command))
            .map_err(|error| error.to_string())
    }

    #[cfg(windows)]
    fn build(
        &self,
        profile: &Profile,
        python: &Path,
        args: Vec<OsString>,
    ) -> Result<Launch, confine::Unavailable> {
        match &self.launcher {
            Some(launcher) => confine::launch_via(launcher, profile, python, &args),
            None => confine::launch(profile, python, args),
        }
    }

    #[cfg(not(windows))]
    fn build(
        &self,
        profile: &Profile,
        python: &Path,
        args: Vec<OsString>,
    ) -> Result<Launch, confine::Unavailable> {
        confine::launch(profile, python, args)
    }

    async fn run(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
    ) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
        let launch = self.launch(command)?;
        let mut command = tokio::process::Command::from(launch.into_command());
        command.kill_on_drop(true);
        let scope = CapScope {
            session: self.session.clone(),
            ..CapScope::default()
        };
        let spec = RunSpec::new(CapClass::Cas, "cas", &scope, None).with_clean_env(true);
        match run_capped(command, spec, stdin, TIMEOUT).await {
            Ok(done) => match done.limited {
                Some(limit) => Err(format!("limit: {limit}")),
                None => Ok((done.code, done.stdout, done.stderr)),
            },
            Err(ToolError::Timeout(seconds)) => {
                Err(format!("limit: no answer within {seconds} seconds"))
            }
            Err(error) => Err(error.to_string()),
        }
    }

    /// Whether every protection is on, by one `status` run inside the confinement.
    async fn check_status(&self) -> Result<(), String> {
        confine::available().map_err(|error| error.to_string())?;
        let (code, stdout, stderr) = self.run("status", None).await?;
        if code == Some(0) {
            return Ok(());
        }
        let missing = serde_json::from_slice::<Value>(&stdout)
            .ok()
            .and_then(|report| report["missing"].as_array().cloned())
            .map(|names| {
                let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
                format!("missing {}", names.join(", "))
            });
        Err(missing.unwrap_or_else(|| outcome(code, &stdout, &stderr).err().unwrap_or_default()))
    }
}

impl ToolProvider for CasTool {
    fn start(&self) -> StartFuture<'_> {
        Box::pin(async move {
            match self.check_status().await {
                Ok(()) => {
                    self.ready.store(true, Ordering::SeqCst);
                    Vec::new()
                }
                Err(why) => vec![format!("The maths tool is not offered: {why}")],
            }
        })
    }

    fn specs(&self) -> Vec<ToolSpec> {
        if !self.ready.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let table = functions();
        let names: Vec<&Value> = table.iter().map(|entry| &entry["name"]).collect();
        let mut description = String::from(
            "Exact algebra and calculus. Give `function` and its `args`. The functions:\n",
        );
        for entry in &table {
            description.push_str(&format!(
                "{}: {} args: {}\n",
                entry["name"].as_str().unwrap_or_default(),
                entry["description"].as_str().unwrap_or_default(),
                entry["input_schema"]
            ));
        }
        vec![ToolSpec {
            name: "cas".into(),
            description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "function": {"type": "string", "enum": names},
                    "args": {"type": "object"}
                },
                "required": ["function", "args"],
                "additionalProperties": false
            }),
        }]
    }

    fn handles(&self, name: &str) -> bool {
        name == "cas" && self.ready.load(Ordering::SeqCst)
    }

    fn read_only(&self, name: &str) -> bool {
        name == "cas"
    }

    fn check(&self, _name: &str, arguments: &str) -> Result<ToolCheck, String> {
        let (function, _) = request(arguments)?;
        Ok(ToolCheck {
            summary: format!("calculate: {function}"),
            ask: false,
            needs_context: false,
            command: None,
        })
    }

    fn call<'a>(
        &'a self,
        _context: &'a ToolContext<'a>,
        _name: &'a str,
        arguments: &'a str,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let (_, body) = request(arguments)?;
            let (code, stdout, stderr) = self.run("run", Some(&body)).await?;
            outcome(code, &stdout, &stderr)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_always_says_which_confinement_it_is_in() {
        for command in ["run", "status"] {
            let args = arguments(command);
            let at = args.iter().position(|arg| arg == "--outer").unwrap();
            assert!(["bwrap", "seatbelt", "broker"].contains(&args[at + 1].to_str().unwrap()));
        }
    }

    #[test]
    fn a_call_is_one_calculation_of_a_listed_function() {
        assert_eq!(functions().len(), 11);
        let (_, body) =
            request(r#"{"function":"solve","args":{"equations":["x^2 = 4"]}}"#).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["calculations"].as_array().unwrap().len(), 1);
        assert!(request(r#"{"function":"exec","args":{}}"#).is_err());
        assert!(request(r#"{"function":"solve","args":"x"}"#).is_err());
    }

    #[test]
    fn a_tool_that_has_not_passed_its_check_is_not_offered() {
        let tool = CasTool::new("env", "env/python", "tmp", None);
        assert!(tool.specs().is_empty() && !tool.handles("cas"));
    }

    #[test]
    fn only_a_result_status_passes_the_output_on() {
        assert_eq!(outcome(Some(10), b"out", b""), Ok("out".into()));
        assert_eq!(
            outcome(Some(4), b"", b"unprotected: missing probe\n"),
            Err("unprotected: missing probe".into())
        );
        assert!(
            outcome(Some(1), b"out", b"trace")
                .unwrap_err()
                .contains('1')
        );
        assert!(outcome(None, b"", b"").unwrap_err().starts_with("limit:"));
    }
}
