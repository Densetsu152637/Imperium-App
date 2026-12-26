//! A tested model holds its placement while the journal commits, and becomes callable after it.

use tokio::sync::{OwnedMutexGuard, oneshot};

use super::recovery::STOPPING;
use super::*;

pub(super) struct Publication<'a> {
    pub(super) id: &'a str,
    pub(super) call: u64,
    pub(super) loaded: Loaded,
    pub(super) seconds: f64,
}

enum Publish<'a> {
    Complete,
    Waiting {
        reservation: Reservation<'a>,
        done: oneshot::Receiver<std::io::Result<()>>,
    },
}

/// A recovery boot counts against memory but is hidden from admissions and listings. Its first
/// lease pins it against eviction. Cancellation stops the backend before returning the memory.
struct Reservation<'a> {
    supervisor: &'a Supervisor,
    id: &'a str,
    call: u64,
    seconds: f64,
    pool: Arc<SlotPool>,
    active: bool,
}

impl Supervisor {
    pub(super) async fn publish_when_ready(
        &self,
        publication: Publication<'_>,
        mode: AcquireMode,
        swapping: OwnedMutexGuard<()>,
    ) -> Result<Option<OwnedMutexGuard<()>>, String> {
        let server = Arc::clone(&publication.loaded.server);
        let waiting = match self.reserve_publication(publication, mode) {
            Ok(Publish::Waiting { reservation, done }) => (reservation, done),
            Ok(Publish::Complete) => return Ok(Some(swapping)),
            Err(problem) => {
                server.stop().await;
                return Err(problem);
            }
        };
        let (mut reservation, done) = waiting;
        drop(swapping);
        self.changed.notify_waiters();

        let written = done.await.unwrap_or_else(|_| {
            Err(std::io::Error::other(
                "the GPU recovery journal worker stopped",
            ))
        });
        if let Err(error) = written {
            if error.kind() == std::io::ErrorKind::Interrupted || server.exited().is_some() {
                server.stop().await;
                reservation.cancel();
                return Err("The model's server stopped while recovery was being verified.".into());
            }
            warn_clear_unsaved(reservation.id, &error);
        }

        reservation.publish()?;
        Ok(None)
    }

    fn reserve_publication<'a>(
        &'a self,
        publication: Publication<'a>,
        mode: AcquireMode,
    ) -> Result<Publish<'a>, String> {
        let Publication {
            id,
            call,
            mut loaded,
            seconds,
        } = publication;
        let mut state = lock(&self.state);
        if mode != AcquireMode::UserTest || !state.is_paused(id) {
            state.publish_load(id, call, mode, loaded, seconds);
            return Ok(Publish::Complete);
        }
        if state.recovery_storage.closing() {
            return Err(STOPPING.to_owned());
        }
        let clear = state
            .recovery_storage
            .clear(id, Arc::downgrade(&loaded.server))
            .unwrap_or_else(|error| {
                warn_clear_unsaved(id, &error);
                None
            });
        let Some(done) = clear else {
            state.publish_load(id, call, mode, loaded, seconds);
            return Ok(Publish::Complete);
        };
        let pool = Arc::clone(&loaded.pool);
        loaded.recovering = true;
        state.loaded.insert(id.to_owned(), loaded);
        state.set_admitted(call, true);
        Ok(Publish::Waiting {
            reservation: Reservation {
                supervisor: self,
                id,
                call,
                seconds,
                pool,
                active: true,
            },
            done,
        })
    }
}

impl Reservation<'_> {
    fn publish(&mut self) -> Result<(), String> {
        let mut state = lock(&self.supervisor.state);
        let mut loaded = take_reserved(&mut state, self.id, &self.pool)
            .ok_or_else(|| "The model's recovery server was retired.".to_owned())?;
        loaded.recovering = false;
        state.publish_load(
            self.id,
            self.call,
            AcquireMode::UserTest,
            loaded,
            self.seconds,
        );
        self.active = false;
        Ok(())
    }

    fn cancel(&mut self) {
        let mut state = lock(&self.supervisor.state);
        let stopped = take_reserved(&mut state, self.id, &self.pool);
        self.active = false;
        drop(state);
        drop(stopped);
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let server = {
            if !self.active {
                return;
            }
            let state = lock(&self.supervisor.state);
            state
                .loaded
                .get(self.id)
                .filter(|entry| entry.recovering && Arc::ptr_eq(&entry.pool, &self.pool))
                .map(|entry| Arc::clone(&entry.server))
        };
        if let (Some(supervisor), Some(server)) = (self.supervisor.me.upgrade(), server) {
            let id = self.id.to_owned();
            let pool = Arc::clone(&self.pool);
            tokio::spawn(async move {
                server.stop().await;
                let stopped = take_reserved(&mut lock(&supervisor.state), &id, &pool);
                drop(stopped);
                lock(&supervisor.memory).load_ended(&id, false);
                supervisor.changed.notify_waiters();
            });
        }
    }
}

/// The user's test proved the model works, so a journal that cannot be updated does not take it
/// away. The entry left behind can only pause the model again after a restart.
fn warn_clear_unsaved(model: &str, error: &std::io::Error) {
    tracing::warn!(
        model,
        %error,
        "could not clear a tested model's pause in the GPU recovery journal; it may be paused \
         again after the daemon restarts"
    );
}

fn take_reserved(state: &mut State, id: &str, pool: &Arc<SlotPool>) -> Option<Loaded> {
    if state
        .loaded
        .get(id)
        .is_some_and(|entry| entry.recovering && Arc::ptr_eq(&entry.pool, pool))
    {
        state.loaded.remove(id)
    } else {
        None
    }
}
