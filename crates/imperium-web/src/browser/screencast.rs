//! The live picture of a tab (`Page.startScreencast`) for a pane that shows it. Nothing is
//! asked of the browser until [`Screencast::open`]; dropping the screencast stops it.
//!
//! Only the newest frame is kept: one that is not read before the next one arrives is dropped.
//! A frame is acknowledged when the reader takes it, so a slow reader slows the browser down
//! instead of growing a queue here.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::conn::Conn;

const MAX_WIDTH: u32 = 1280;
const MAX_HEIGHT: u32 = 900;
const QUALITY: u32 = 60;
/// The least time between two frames handed out (about ten a second).
const INTERVAL: Duration = Duration::from_millis(100);
/// The longest frame kept, in base64 bytes; a longer one is acknowledged and not shown.
const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Unacknowledged frames remembered; the browser stops sending well before this.
const MAX_ACKS: usize = 8;

#[derive(Default)]
struct State {
    /// The newest frame not yet taken: a base64 JPEG.
    frame: Option<String>,
    /// The browser's numbers of the frames to acknowledge.
    acks: Vec<i64>,
    /// No more frames will come.
    ended: bool,
}

/// Where the connection's reader puts the frames of one tab.
#[derive(Default)]
pub(crate) struct Slot {
    state: Mutex<State>,
    ready: Notify,
}

impl Slot {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes in the parameters of a `Page.screencastFrame` event.
    pub(crate) fn push(&self, params: &Value) {
        let mut state = self.state();
        if let Some(ack) = params["sessionId"].as_i64() {
            if state.acks.len() >= MAX_ACKS {
                state.acks.remove(0);
            }
            state.acks.push(ack);
        }
        // Too long a frame is kept as "none", and the reader still acknowledges it.
        state.frame = params["data"]
            .as_str()
            .filter(|data| data.len() <= MAX_FRAME)
            .map(str::to_string);
        drop(state);
        self.ready.notify_one();
    }

    pub(crate) fn end(&self) {
        self.state().ended = true;
        self.ready.notify_one();
    }
}

/// A running screencast of one tab. Switching tabs does not move it: open another.
pub struct Screencast {
    conn: Arc<Conn>,
    session: String,
    slot: Arc<Slot>,
    last: Option<Instant>,
}

impl Screencast {
    /// Starts the screencast of the tab whose debugger session is `session`, ending one that
    /// was already running on it.
    pub(super) async fn open(
        conn: Arc<Conn>,
        session: String,
        limit: Duration,
    ) -> Result<Screencast, String> {
        let slot = conn.cast(&session);
        let screencast = Screencast {
            conn,
            session,
            slot,
            last: None,
        };
        screencast
            .conn
            .call(
                limit,
                Some(&screencast.session),
                "Page.startScreencast",
                json!({"format": "jpeg", "quality": QUALITY,
                       "maxWidth": MAX_WIDTH, "maxHeight": MAX_HEIGHT}),
            )
            .await?;
        Ok(screencast)
    }

    /// The next frame, a base64 JPEG; `None` once the browser closed or another screencast
    /// took this tab over. Dropping the future loses no frame.
    pub async fn next(&mut self) -> Option<String> {
        if let Some(last) = self.last {
            tokio::time::sleep_until(last + INTERVAL).await;
        }
        loop {
            let (frame, acks, ended) = {
                let mut state = self.slot.state();
                (
                    state.frame.take(),
                    std::mem::take(&mut state.acks),
                    state.ended,
                )
            };
            for ack in acks {
                self.conn.fire(
                    Some(&self.session),
                    "Page.screencastFrameAck",
                    json!({"sessionId": ack}),
                );
            }
            if let Some(frame) = frame {
                self.last = Some(Instant::now());
                return Some(frame);
            }
            if ended {
                return None;
            }
            self.slot.ready.notified().await;
        }
    }
}

impl Drop for Screencast {
    fn drop(&mut self) {
        if self.conn.uncast(&self.session, &self.slot) {
            self.conn
                .fire(Some(&self.session), "Page.stopScreencast", json!({}));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cdp::{Pipe, Remote};

    async fn command(remote: &mut Remote) -> Value {
        let bytes = tokio::time::timeout(Duration::from_secs(10), remote.commands.recv())
            .await
            .expect("a command")
            .expect("an open pipe");
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn send(remote: &Remote, value: Value) {
        remote
            .replies
            .send(value.to_string().into_bytes())
            .await
            .unwrap();
    }

    fn frame(number: i64, data: &str) -> Value {
        json!({"method": "Page.screencastFrame", "sessionId": "S0",
               "params": {"sessionId": number, "data": data}})
    }

    async fn opened(conn: &Arc<Conn>, remote: &mut Remote) -> Screencast {
        let open = tokio::spawn(Screencast::open(
            Arc::clone(conn),
            "S0".into(),
            Duration::from_secs(10),
        ));
        let start = command(remote).await;
        assert_eq!(start["method"], "Page.startScreencast");
        assert_eq!(start["params"]["maxWidth"], 1280);
        assert_eq!(start["params"]["quality"], 60);
        send(remote, json!({"id": start["id"], "result": {}})).await;
        open.await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn nothing_streams_until_a_screencast_is_open_and_dropping_it_stops_it() {
        let (pipe, mut remote) = Pipe::pair();
        let conn = Conn::new(pipe, PathBuf::from("log"));
        send(&remote, frame(1, "unasked")).await;
        // Let the reader take the event before a screencast is there to catch it.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(conn.frames_taken_in(), 0);
        let screencast = opened(&conn, &mut remote).await;
        assert_eq!(conn.frames_taken_in(), 0);
        drop(screencast);
        assert_eq!(command(&mut remote).await["method"], "Page.stopScreencast");
    }

    #[tokio::test]
    async fn a_slow_reader_gets_only_the_newest_frame_and_acknowledges_on_reading() {
        let (pipe, mut remote) = Pipe::pair();
        let conn = Conn::new(pipe, PathBuf::from("log"));
        let mut screencast = opened(&conn, &mut remote).await;
        for number in 1..=20 {
            send(&remote, frame(number, &format!("F{number}"))).await;
        }
        while conn.frames_taken_in() < 20 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Nothing is acknowledged before the reader takes a frame.
        assert!(remote.commands.try_recv().is_err());
        assert_eq!(screencast.next().await.as_deref(), Some("F20"));
        assert!(screencast.slot.state().frame.is_none());
        let ack = command(&mut remote).await;
        assert_eq!(ack["method"], "Page.screencastFrameAck");
        assert_eq!(ack["params"]["sessionId"], 13);
    }

    #[tokio::test]
    async fn a_closed_browser_ends_the_screencast() {
        let (pipe, mut remote) = Pipe::pair();
        let conn = Conn::new(pipe, PathBuf::from("log"));
        let mut screencast = opened(&conn, &mut remote).await;
        drop(remote);
        assert_eq!(screencast.next().await, None);
    }
}
