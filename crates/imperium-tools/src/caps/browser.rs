//! Resource ownership for the Windows browser, which is created by the debugger pipe launcher.

use std::io;
use std::os::windows::io::BorrowedHandle;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, Ordering};

use imperium_limits::{Adopted, UnitSpec, windows::Job};

use super::admission::refuse_without_unit;

use super::*;

const LABEL: &str = "the browser";

/// One job owns the browser and all of its children, with limits when the daemon has a plan.
pub struct BrowserTree(Tree);

enum Tree {
    Managed(Arc<Managed>),
    Uncapped(Job),
}

struct Managed {
    unit: Adopted,
    report: Report,
    noticed_stop: AtomicBool,
}

impl BrowserTree {
    /// Attaches the real, still-suspended browser PID before it can start any helpers.
    /// The caller must terminate the suspended process on error.
    pub fn attach(pid: u32, process: BorrowedHandle<'_>) -> io::Result<Self> {
        let Some(source) = source() else {
            return Self::cleanup_job(process);
        };
        let scope = CapScope::default();
        let Some(plan) = source.plan(Class::Browser, &scope) else {
            if source.requires_unit(Class::Browser) {
                return Err(io::Error::other(refuse_without_unit(
                    source.as_ref(),
                    Class::Browser,
                    LABEL,
                    &scope,
                )));
            }
            return Self::cleanup_job(process);
        };
        let report = Report {
            source,
            session: None,
            agent: None,
            class: Class::Browser.as_str(),
            label: LABEL.into(),
        };
        let spec = UnitSpec {
            class: Class::Browser,
            caps: if plan.warn {
                Caps::default()
            } else {
                plan.caps
            },
            session: None,
            label: LABEL.into(),
        };
        match plan.limits.adopt(spec, pid) {
            Ok(unit) => {
                let managed = Arc::new(Managed {
                    unit,
                    report,
                    noticed_stop: AtomicBool::new(false),
                });
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    runtime.spawn(watch(Arc::downgrade(&managed), plan));
                }
                return Ok(Self(Tree::Managed(managed)));
            }
            Err(error) if !plan.warn => {
                let message = format!(
                    "{error}. The browser did not run: its resource job could not be made."
                );
                report.notice(Limit::Unmeasured, 0, 0, "refused_start", message.clone());
                return Err(io::Error::other(message));
            }
            Err(error) => {
                report.notice(
                    Limit::Unmeasured,
                    0,
                    0,
                    "warned",
                    format!(
                        "{error}. The browser will use a cleanup job without resource monitoring."
                    ),
                );
            }
        }
        Self::cleanup_job(process)
    }

    fn cleanup_job(process: BorrowedHandle<'_>) -> io::Result<Self> {
        let job = Job::new()?;
        job.limit(&Caps::default(), false)?;
        job.track_exits();
        job.assign(process)?;
        Ok(Self(Tree::Uncapped(job)))
    }

    /// Terminates the owned job, without waiting for its processes to exit.
    pub fn stop(&self) {
        match &self.0 {
            Tree::Managed(managed) => {
                managed.publish_stop();
                managed.unit.stop();
            }
            Tree::Uncapped(job) => job.terminate(),
        }
    }

    /// True only when every member is shown to be gone. It reads the process list: call it off
    /// the async workers.
    #[must_use]
    pub fn exited(&self) -> bool {
        match &self.0 {
            Tree::Managed(managed) => {
                managed.publish_stop();
                managed.unit.tree_exited()
            }
            Tree::Uncapped(job) => job.exited(),
        }
    }
}

impl Managed {
    fn publish_stop(&self) {
        let Some((limit, value)) = self.unit.limited() else {
            return;
        };
        if self.noticed_stop.swap(true, Ordering::SeqCst) {
            return;
        }
        let usage = self.unit.usage();
        let peak = if matches!(
            limit,
            Limit::Memory | Limit::SessionMemory | Limit::TotalMemory
        ) {
            usage.peak_memory_bytes
        } else {
            u64::from(usage.peak_processes)
        };
        let key = setting(self.report.class, limit);
        let message = stopped_text_for(self.report.class, limit, value, peak, &key);
        self.report.notice(limit, value, peak, "stopped", message);
    }
}

async fn watch(tree: Weak<Managed>, plan: Plan) {
    let mut near = false;
    let mut warned = false;
    loop {
        tokio::time::sleep(WATCH_POLL).await;
        let Some(tree) = tree.upgrade() else { break };
        tree.publish_stop();
        if tree.unit.tree_exited() {
            break;
        }
        let Some(cap) = plan.caps.memory_bytes else {
            continue;
        };
        let usage = tree.unit.usage();
        let peak = usage.peak_memory_bytes.max(usage.memory_bytes);
        if plan.warn && !warned && peak > cap {
            warned = true;
            let message = format!(
                "{}; limits.mode is \"warn\", so nothing was stopped.",
                what(Limit::Memory, cap, peak)
            );
            tree.report
                .notice(Limit::Memory, cap, peak, "warned", message);
        } else if !near
            && !warned
            && usage.memory_bytes.saturating_mul(100) >= cap.saturating_mul(NEAR_PERCENT)
        {
            near = true;
            tree.report.notice(
                Limit::Memory,
                cap,
                peak,
                "near_limit",
                near_text(cap, usage.memory_bytes),
            );
        }
    }
}
