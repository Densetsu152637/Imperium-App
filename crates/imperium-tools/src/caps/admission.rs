//! Admits child processes to cap units and attaches their streams.

use imperium_limits::UnitSpec;

use super::*;

/// Reports that `label`, of `class`, was refused because it would run without its caps, and gives
/// the text for whoever asked for it.
pub(super) fn refuse_without_unit(
    source: &dyn CapSource,
    class: Class,
    label: &str,
    scope: &CapScope,
) -> String {
    let unit = clean_label(label);
    let message = format!(
        "refused_start: {unit} was not started: limits.mode is \"enforce\" and this daemon could \
         not set up resource caps. `imperium limits status` says why. \
         Restart Imperium, or set limits.mode to \"warn\" to run it without caps."
    );
    source.notice(LimitNotice {
        session_id: scope.session.clone(),
        agent_id: None,
        class: class.as_str(),
        unit,
        limit: Limit::Unmeasured.as_str(),
        value: 0,
        peak: 0,
        action: "refused_start",
        setting: "limits.mode".into(),
        message: message.clone(),
    });
    message
}

impl Capped {
    /// Starts `command` (stdio is set here: stdin piped when `stdin`, else null; stdout and
    /// stderr piped) in a unit when the daemon has a plan, else as a plain child.
    ///
    /// # Errors
    /// When it cannot start (the program's own error, or the Landlock tier's fail-closed one),
    /// or its unit could not be made (`refused_start`, reported; nothing of it ran).
    pub(crate) fn spawn(
        command: Command,
        spec: RunSpec<'_>,
        stdin: bool,
        container: Option<ContainerGuard>,
    ) -> Result<Self, ToolError> {
        Self::spawn_io(command, spec, SpawnIo::piped(stdin), container)
    }

    /// [`Capped::spawn`] with the standard streams (and a hook on the command that really starts)
    /// given by `io`.
    pub(crate) fn spawn_io(
        command: Command,
        spec: RunSpec<'_>,
        io: SpawnIo,
        container: Option<ContainerGuard>,
    ) -> Result<Self, ToolError> {
        let plan = source().and_then(|source| {
            source
                .plan_with_inline(spec.class, spec.scope, spec.mcp_caps)
                .map(|p| (source, p))
        });
        let Some((source, plan)) = plan else {
            if let Some(source) = source()
                && source.requires_unit(spec.class)
            {
                return Err(ToolError::Io(refuse_without_unit(
                    source.as_ref(),
                    spec.class,
                    spec.label,
                    spec.scope,
                )));
            }
            return Self::spawn_plain(command, spec.class, io, container);
        };
        Self::spawn_planned(command, spec, io, container, source, plan)
    }

    fn spawn_planned(
        command: Command,
        spec: RunSpec<'_>,
        io: SpawnIo,
        container: Option<ContainerGuard>,
        source: &'static Arc<dyn CapSource>,
        plan: Plan,
    ) -> Result<Self, ToolError> {
        let SpawnIo {
            stdin,
            stdout,
            stderr,
            after,
        } = io;
        let class = spec.class.as_str();
        let report = Report {
            source,
            session: spec.scope.session.clone(),
            agent: spec.owner.map(str::to_owned),
            class,
            label: clean_label(spec.label),
        };
        let group = spec
            .scope
            .session
            .as_deref()
            .map(|session| enter(&plan, session));
        // Warn mode sets no enforced cap anywhere.
        let caps = if plan.warn {
            Caps::default()
        } else {
            plan.caps
        };
        let unit_spec = UnitSpec {
            class: spec.class,
            caps,
            session: group,
            label: report.label.clone(),
        };
        // Only the unit's own setup is `refused_start`; the program not starting is its own
        // error.
        let refused = |error: &imperium_limits::LimitError| {
            if error.stage == "spawn" {
                return ToolError::Io(format!("could not start the command: {}", error.message));
            }
            let message =
                format!("{error}. The command did not run: its resource unit could not be made.");
            report.notice(Limit::Unmeasured, 0, 0, "refused_start", message.clone());
            ToolError::Io(message)
        };
        // What a cleared environment held, to set again behind the launcher (Linux), which is
        // built from the variables set on the command and never sees `env_clear`.
        #[cfg(target_os = "linux")]
        let clean_env: Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> =
            spec.clean_env.then(|| {
                command
                    .as_std()
                    .get_envs()
                    .filter_map(|(key, value)| Some((key.to_owned(), value?.to_owned())))
                    .collect()
            });
        let mut wrapped = plan
            .limits
            .wrap(unit_spec, command, spec.confinement)
            .map_err(|error| refused(&error))?;
        #[cfg(target_os = "linux")]
        if let Some(variables) = clean_env {
            wrapped.env_clear();
            for (key, value) in variables {
                wrapped.env(key, value);
            }
        }
        // Rebuilt behind the launcher on Linux, which drops this hook: set it again.
        #[cfg(target_os = "linux")]
        imperium_ipc::close_inherited_on_exec(wrapped.as_std_mut());
        wrapped.stdin(stdin).stdout(stdout).stderr(stderr);
        if let Some(after) = after {
            after(&mut wrapped);
        }
        let mut unit = wrapped.spawn().map_err(|error| refused(&error))?;
        // The watcher ends with the unit.
        if plan.caps.memory_bytes.is_some() || (plan.warn && plan.session.is_some()) {
            tokio::spawn(watch_unit(
                unit.handle(),
                plan.caps.memory_bytes,
                plan.warn,
                report.clone(),
            ));
        }
        Ok(Self {
            stdin: unit.stdin.take(),
            stdout: unit.stdout.take(),
            stderr: unit.stderr.take(),
            kind: Kind::Unit(unit),
            report: Some(report),
            container,
        })
    }

    fn spawn_plain(
        mut command: Command,
        class: Class,
        io: SpawnIo,
        container: Option<ContainerGuard>,
    ) -> Result<Self, ToolError> {
        let SpawnIo {
            stdin,
            stdout,
            stderr,
            after,
        } = io;
        command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true);
        // Its own process group, so a stop reaches what it started.
        #[cfg(unix)]
        command.process_group(0);
        if let Some(after) = after {
            after(&mut command);
        }
        #[cfg(unix)]
        if class == Class::Browser {
            let mut unit = Unit::start_browser_tree(command)
                .map_err(|error| ToolError::Io(error.to_string()))?;
            return Ok(Self {
                stdin: unit.stdin.take(),
                stdout: unit.stdout.take(),
                stderr: unit.stderr.take(),
                kind: Kind::Unit(unit),
                report: None,
                container,
            });
        }
        #[cfg(windows)]
        let _ = class;
        // The Landlock tier's hook is still on the command here.
        #[cfg(not(windows))]
        let started = command.spawn();
        // With no unit it still starts in the daemon's agent job.
        #[cfg(windows)]
        let started = imperium_limits::windows::spawn_in_agent_job(&mut command);
        let mut child = started.map_err(|error| crate::sandbox::spawn_error(&error))?;
        Ok(Self {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
            kind: Kind::Plain(child),
            report: None,
            container,
        })
    }
}
