use imperium_config::autostart;
use imperium_protocol::methods::DaemonAutostart;

use super::*;

fn internal_autostart(reason: impl std::fmt::Display) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, format!("start at login: {reason}"))
}

impl Connection {
    /// The `system` methods: `None` for a method of another group.
    pub(super) fn dispatch_system(
        &mut self,
        c: &mut Dispatch<'_>,
    ) -> Option<Result<Value, ErrorObject>> {
        Some(match c.method {
            DaemonAutostartGet::NAME => {
                call::<DaemonAutostartGet>(c.params.take(), |_: DaemonAutostartGetParams| {
                    self.autostart_state()
                })
            }
            DaemonAutostartSet::NAME => {
                call::<DaemonAutostartSet>(c.params.take(), |p: DaemonAutostartSetParams| {
                    self.user_only_widening(false, "starting the daemon at login")?;
                    let exe = self.autostart_support().map_err(internal_autostart)?;
                    if p.enabled {
                        autostart::enable(&exe).map(drop)
                    } else {
                        autostart::disable().map(drop)
                    }
                    .map_err(|error| internal_autostart(error.to_string()))?;
                    self.autostart_state()
                })
            }
            EventsSubscribe::NAME => {
                call::<EventsSubscribe>(c.params.take(), |params: EventsSubscribeParams| {
                    self.events.subscribe(&params.topics)?;
                    Ok(self.events.selection())
                })
            }
            EventsUnsubscribe::NAME => {
                call::<EventsUnsubscribe>(c.params.take(), |params: EventsUnsubscribeParams| {
                    self.events.unsubscribe(&params.topics)?;
                    Ok(self.events.selection())
                })
            }
            SystemResources::NAME => call_later::<SystemResources, _>(
                c.params.take(),
                c.later,
                |_: SystemResourcesParams| {
                    let state = Arc::clone(&self.state);
                    async move { Ok(crate::resources::snapshot(&state).await) }
                },
            ),
            SystemResourcesSubscribe::NAME => call::<SystemResourcesSubscribe>(
                c.params.take(),
                |params: SystemResourcesSubscribeParams| {
                    let monitor = Arc::clone(self.state.resource_monitor());
                    if !params.on {
                        self.resources = None;
                    } else if self.resources.is_none() {
                        self.resources = Some(monitor.watch(&self.state));
                    }
                    Ok(SystemResourcesSubscribeResult {
                        on: params.on,
                        interval_ms: u32::try_from(monitor.interval().as_millis())
                            .unwrap_or(u32::MAX),
                    })
                },
            ),
            SystemHandoff::NAME => {
                call::<SystemHandoff>(c.params.take(), |_: SystemHandoffParams| {
                    // Only the user's own local process may ask for a restart snapshot.
                    self.user_only("hand the daemon over for an update")?;
                    let path = self.state.write_handoff().map_err(|error| {
                        ErrorObject::new(codes::INTERNAL_ERROR, error.to_string())
                    })?;
                    Ok(SystemHandoffResult {
                        snapshot: path.display().to_string(),
                    })
                })
            }
            Shutdown::NAME => call::<Shutdown>(c.params.take(), |_: ShutdownParams| {
                tracing::info!("a client asked imperium-core to stop");
                self.state.request_shutdown();
                Ok(ShutdownResult {
                    pid: std::process::id(),
                })
            }),
            SystemLease::NAME => {
                call::<SystemLease>(c.params.take(), |params: SystemLeaseParams| {
                    // One lease per connection: asking again returns the one held.
                    if let Some(held) = &self.lease {
                        return Ok(SystemLeaseResult { id: held.id() });
                    }
                    let held = self
                        .state
                        .acquire_lease(params.kind, params.pid, &params.label)
                        .map_err(|_| {
                            ErrorObject::new(
                                codes::DAEMON_STOPPING,
                                "imperium-core is exiting because nothing uses it; start a new one",
                            )
                        })?;
                    let id = held.id();
                    self.lease = Some(held);
                    Ok(SystemLeaseResult { id })
                })
            }
            SystemLifetime::NAME => {
                call::<SystemLifetime>(c.params.take(), |params: SystemLifetimeParams| {
                    if let Some(persistent) = params.persistent {
                        self.state.set_persistent(persistent);
                    }
                    Ok(self.state.lifetime_status())
                })
            }
            Ping::NAME => call::<Ping>(c.params.take(), |_: PingParams| {
                Ok(PingResult {
                    uptime_ms: self.state.uptime_ms(),
                })
            }),
            _ => return None,
        })
    }
}

impl Connection {
    /// The executable a login entry would start, or why there can be none.
    fn autostart_support(&self) -> Result<std::path::PathBuf, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let appdir = std::env::var_os("APPDIR").map(std::path::PathBuf::from);
        autostart::support(&exe, appdir.as_deref(), self.on_server())?;
        Ok(exe)
    }

    fn autostart_state(&self) -> Result<DaemonAutostart, ErrorObject> {
        let supported = self.autostart_support().is_ok();
        // A system whose entry cannot be read has none to report.
        let enabled = supported && autostart::is_enabled().map_err(internal_autostart)?;
        Ok(DaemonAutostart { enabled, supported })
    }
}
