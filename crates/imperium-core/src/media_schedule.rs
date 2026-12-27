//! Speech and local video jobs scheduled with the language models: a job claims the memory it
//! needs, idle models are unloaded for it (by `media.make_room`), and busy ones are waited for.
//! Without a supervisor (local models off) a job runs at once.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::time::Duration;

use imperium_local::supervisor::Supervisor;
use imperium_media::{ClaimFuture, JobScheduler, MediaClaim, MediaJob, NoticeFn};
use imperium_protocol::session::ROOT_AGENT;

use crate::media_sidecar::Withdraw;
use crate::state::DaemonState;

const GIB: u64 = 1 << 30;
/// What a job needs, in `(vram, ram)` bytes. The sidecar reserves its own memory when it loads.
const SPEECH_NEED: (u64, u64) = (GIB, 2 * GIB);
// The settings have no `media.video.vram_gb` yet: a common size for a local video model.
const VIDEO_NEED: (u64, u64) = (12 * GIB, 0);
/// How long a job waits for busy models (`media.wait_minutes`, not yet a setting).
const WAIT: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_secs(2);

/// `media.make_room`. The settings have no row for it yet, so the daemon always asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum MakeRoom {
    Ask,
    Always,
    Never,
}

/// What the scheduler reads from, and asks of, the local model supervisor.
pub(crate) trait Planner: Send + Sync + fmt::Debug {
    /// `(vram, ram, unified)`: what models may use, side loads taken off.
    fn budget(&self) -> (u64, u64, bool);
    /// `(vram, ram)` the loaded models use.
    fn used(&self) -> (u64, u64);
    /// Loaded models nothing is using.
    fn idle(&self) -> Vec<String>;
    fn unload<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
    /// Holds `(vram, ram)` under `holder`; zeroes give it back.
    fn reserve(&self, holder: &'static str, vram: u64, ram: u64);
}

impl Planner for Arc<Supervisor> {
    fn budget(&self) -> (u64, u64, bool) {
        let budget = Supervisor::budget(self);
        (budget.vram_bytes, budget.ram_bytes, budget.unified)
    }

    fn used(&self) -> (u64, u64) {
        self.loaded().iter().fold((0, 0), |(vram, ram), model| {
            (vram + model.vram_bytes, ram + model.ram_bytes)
        })
    }

    fn idle(&self) -> Vec<String> {
        self.loaded()
            .into_iter()
            .filter(|m| m.slots_in_use == 0 && m.queued == 0 && !m.claimed && !m.crashed)
            .map(|m| m.model_id)
            .collect()
    }

    fn unload<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        // The supervisor refuses a model in use, queued or claimed.
        Box::pin(async move { Supervisor::unload(self, id).await.is_ok() })
    }

    fn reserve(&self, holder: &'static str, vram: u64, ram: u64) {
        self.set_side_load_for(holder, vram, ram);
    }
}

/// Gives the reservation back when the job ends or is dropped.
struct Claim {
    planner: Arc<dyn Planner>,
    holder: &'static str,
    _one: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.planner.reserve(self.holder, 0, 0);
    }
}

/// The one-job-at-a-time lock, saying so when another job has it.
async fn take_turn(
    jobs: &Arc<tokio::sync::Mutex<()>>,
    notice: &NoticeFn<'_>,
) -> tokio::sync::OwnedMutexGuard<()> {
    if let Ok(one) = jobs.clone().try_lock_owned() {
        return one;
    }
    notice("waiting for another media job to finish".into());
    jobs.clone().lock_owned().await
}

/// Takes the media job's turn and waits until `need` fits, unloading idle models as `make_room`
/// allows. `ask` is called at most once, without the turn held, so an unanswered card holds up no
/// other job; `notice` when the job has to wait.
async fn make_room<A, F>(
    jobs: &Arc<tokio::sync::Mutex<()>>,
    planner: &dyn Planner,
    mode: MakeRoom,
    need: (u64, u64),
    ask: A,
    notice: &NoticeFn<'_>,
) -> Result<((u64, u64), tokio::sync::OwnedMutexGuard<()>), String>
where
    A: FnOnce() -> F,
    F: Future<Output = bool>,
{
    let mut one = take_turn(jobs, notice).await;
    let mut deadline = tokio::time::Instant::now() + WAIT;
    let mut ask = Some(ask);
    let mut approved = mode == MakeRoom::Always;
    let mut told = false;
    loop {
        let (vram, ram, unified) = planner.budget();
        let (used_vram, used_ram) = planner.used();
        // Never wait for more than the machine could ever give.
        let (need_vram, need_ram) = if unified {
            (0, need.0.saturating_add(need.1).min(ram))
        } else {
            (need.0.min(vram), need.1.min(ram))
        };
        if vram.saturating_sub(used_vram) >= need_vram && ram.saturating_sub(used_ram) >= need_ram {
            return Ok(((need_vram, need_ram), one));
        }
        let idle = planner.idle();
        if let Some(id) = idle.first()
            && mode != MakeRoom::Never
        {
            if !approved && let Some(ask) = ask.take() {
                drop(one);
                if !ask().await {
                    return Err(
                        "you did not allow unloading a local model, so the media job \
                                was not run"
                            .into(),
                    );
                }
                approved = true;
                // The memory may have changed while the card waited: look again.
                one = take_turn(jobs, notice).await;
                deadline = tokio::time::Instant::now() + WAIT;
                continue;
            }
            if approved && planner.unload(id).await {
                continue;
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the local models did not free enough memory in {} minutes, so the media job \
                 was not run",
                WAIT.as_secs() / 60
            ));
        }
        if !told {
            told = true;
            notice(format!(
                "waiting for the local models to free memory for a media job (up to {} minutes)",
                WAIT.as_secs() / 60
            ));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// The daemon's [`JobScheduler`] for one session.
#[derive(Debug)]
pub(crate) struct SessionScheduler {
    pub(crate) state: Weak<DaemonState>,
    pub(crate) session_id: String,
}

impl JobScheduler for SessionScheduler {
    fn claim<'a>(&'a self, job: MediaJob, notice: &'a NoticeFn<'a>) -> ClaimFuture<'a> {
        Box::pin(async move {
            let state = self.state.upgrade().ok_or("the daemon is stopping")?;
            let Some(supervisor) = state.local_supervisor() else {
                return Ok(Box::new(()) as MediaClaim);
            };
            let planner: Arc<dyn Planner> = Arc::new(supervisor);
            let (holder, need) = match job {
                // A running sidecar already holds its memory.
                MediaJob::Speech if state.media_sidecar().is_running() => {
                    return Ok(Box::new(()) as MediaClaim);
                }
                MediaJob::Speech => ("media-speech", SPEECH_NEED),
                MediaJob::Video => ("media-video", VIDEO_NEED),
            };
            let (daemon, session) = (&*state, self.session_id.as_str());
            let ask = move || async move {
                let (id, answer) = daemon.approvals().request_for_session(
                    daemon,
                    "media_make_room",
                    session,
                    ROOT_AGENT,
                    "Unload idle local models to make room for a media job".to_string(),
                );
                let _withdraw = Withdraw { state: daemon, id };
                answer.await.unwrap_or(false)
            };
            let ((vram, ram), one) = make_room(
                &state.media_job_lock,
                planner.as_ref(),
                MakeRoom::Ask,
                need,
                ask,
                notice,
            )
            .await?;
            // Speech is reserved by the sidecar as it loads; video runs outside the daemon.
            if job == MediaJob::Video {
                planner.reserve(holder, vram, ram);
            }
            Ok(Box::new(Claim {
                planner,
                holder,
                _one: one,
            }) as MediaClaim)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// One model of 8 GiB VRAM on a 16 GiB card.
    #[derive(Debug, Default)]
    struct Fake {
        busy: bool,
        unloaded: Mutex<Vec<String>>,
        held: Mutex<(u64, u64)>,
    }

    impl Planner for Fake {
        fn budget(&self) -> (u64, u64, bool) {
            (16 * GIB, 32 * GIB, false)
        }
        fn used(&self) -> (u64, u64) {
            if self.unloaded.lock().unwrap().is_empty() {
                (8 * GIB, GIB)
            } else {
                (0, 0)
            }
        }
        fn idle(&self) -> Vec<String> {
            if self.busy || !self.unloaded.lock().unwrap().is_empty() {
                Vec::new()
            } else {
                vec!["m".into()]
            }
        }
        fn unload<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
            self.unloaded.lock().unwrap().push(id.into());
            Box::pin(async { true })
        }
        fn reserve(&self, _holder: &'static str, vram: u64, ram: u64) {
            *self.held.lock().unwrap() = (vram, ram);
        }
    }

    async fn run(fake: &Fake, mode: MakeRoom, yes: bool) -> (bool, usize, Vec<String>) {
        let asked = AtomicUsize::new(0);
        let notices = Mutex::new(Vec::new());
        let result = make_room(
            &Arc::default(),
            fake,
            mode,
            VIDEO_NEED,
            || async {
                asked.fetch_add(1, Ordering::SeqCst);
                yes
            },
            &|text| notices.lock().unwrap().push(text),
        )
        .await;
        let notices = notices.into_inner().unwrap();
        (result.is_ok(), asked.into_inner(), notices)
    }

    #[tokio::test(start_paused = true)]
    async fn ask_always_and_never() {
        let fake = Fake::default();
        assert_eq!(run(&fake, MakeRoom::Ask, true).await, (true, 1, vec![]));
        assert_eq!(fake.unloaded.lock().unwrap().as_slice(), ["m"]);

        let fake = Fake::default();
        assert_eq!(run(&fake, MakeRoom::Ask, false).await, (false, 1, vec![]));
        assert!(fake.unloaded.lock().unwrap().is_empty());

        let fake = Fake::default();
        assert_eq!(run(&fake, MakeRoom::Always, false).await, (true, 0, vec![]));

        let fake = Fake::default();
        let (ran, asked, notices) = run(&fake, MakeRoom::Never, true).await;
        assert!(!ran && asked == 0 && notices.len() == 1);
        assert!(fake.unloaded.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_card_holds_up_no_other_job() {
        let jobs = Arc::new(tokio::sync::Mutex::new(()));
        let unanswered = {
            let jobs = jobs.clone();
            tokio::spawn(async move {
                let fake = Fake::default();
                make_room(
                    &jobs,
                    &fake,
                    MakeRoom::Ask,
                    VIDEO_NEED,
                    std::future::pending::<bool>,
                    &|_| {},
                )
                .await
                .is_ok()
            })
        };
        tokio::task::yield_now().await;
        assert!(
            jobs.try_lock().is_ok(),
            "the card is open, the turn is free"
        );
        unanswered.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_model_is_waited_for_and_never_unloaded() {
        let fake = Fake {
            busy: true,
            ..Fake::default()
        };
        let (ran, asked, notices) = run(&fake, MakeRoom::Always, true).await;
        assert!(!ran && asked == 0);
        assert!(notices[0].contains("waiting"), "{notices:?}");
        assert!(fake.unloaded.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_a_wait_or_a_claim_releases_it() {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        let fake = Arc::new(Fake::default());
        let claim = Claim {
            planner: fake.clone(),
            holder: "media-video",
            _one: lock.clone().lock_owned().await,
        };
        fake.reserve("media-video", GIB, 0);
        drop(claim);
        assert_eq!(*fake.held.lock().unwrap(), (0, 0));
        assert!(lock.try_lock().is_ok());

        // A stopped session drops the waiting future, and with it the lock.
        let waiting = {
            let lock = lock.clone();
            tokio::spawn(async move {
                let _one = lock.lock_owned().await;
                let busy = Fake {
                    busy: true,
                    ..Fake::default()
                };
                run(&busy, MakeRoom::Always, true).await
            })
        };
        tokio::task::yield_now().await;
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        assert!(lock.try_lock().is_ok());
    }
}
