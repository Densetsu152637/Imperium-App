//! The Android end-to-end job's entry point (the `e2e` feature, debug builds only): takes the
//! test harness's pairing URI from a file in the app's private folder, pairs, and approves the
//! queued request through the same command layer, credential store and pinned TLS the page uses.
//! The job can write the file because a debug build allows `run-as`. A build without the feature
//! has none of this; the phone workflow checks a release build for it.

use std::time::Duration;

use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Wry};

use crate::alerts::{self, Alerts};
use crate::announce;
use crate::bridge::{Bridge, ComputerView};
use crate::pairing::PairingEntry;

#[cfg(not(debug_assertions))]
compile_error!("the `e2e` feature pairs without the user: it is for debug builds only");

/// What `test/ci/android-e2e.sh` writes and waits for, and what the release check looks for.
const URI_FILE: &str = "imperium-phone-e2e-uri";
const LOG_MARK: &str = "IMPERIUM_PHONE_E2E";

const ATTEMPTS: u32 = 120;
const PAUSE: Duration = Duration::from_millis(500);

/// Lets the page call [`e2e_pet_shown`]: the app's own commands are refused without a permission.
const CAPABILITY: &str =
    r#"{"identifier":"e2e","windows":["main"],"permissions":["allow-e2e-pet-shown"]}"#;

/// The page shows the celebrating pet: its pat button, in the web view's pixels, which the job
/// offsets by the web view's place on screen.
#[tauri::command]
pub fn e2e_pet_shown(bounds: [i32; 4]) {
    let [x, y, width, height] = bounds;
    announce(&format!(
        "{LOG_MARK} pet: celebrating bounds={x},{y},{width},{height}"
    ));
}

/// Runs the flow beside the page, and logs how it ended.
pub fn start(app: AppHandle<Wry>) {
    if let Err(error) = app.add_capability(CAPABILITY) {
        announce(&format!("{LOG_MARK} failed: {error}"));
    }
    tauri::async_runtime::spawn(async move {
        match approve_one(&app).await {
            Ok(()) => announce(&format!("{LOG_MARK} approved")),
            Err(error) => announce(&format!("{LOG_MARK} failed: {error}")),
        }
    });
}

async fn approve_one(app: &AppHandle<Wry>) -> Result<(), String> {
    let path = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?
        .join(URI_FILE);
    let text = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
    std::fs::remove_file(&path).map_err(|error| error.to_string())?;
    let entry = PairingEntry::Link {
        uri: text.trim().to_string(),
    };
    let bridge = app.state::<Bridge>();
    let computer = bridge
        .pair(entry, "Android emulator", crate::now())
        .await
        .map_err(|error| error.message)?;
    let id = waiting_approval(&bridge, &computer).await?;
    // One look before answering, so the job sees a notification for this request with the app
    // in the foreground, and the background check is scheduled as after a pairing by hand.
    if let Some(alerts) = app.try_state::<Alerts>() {
        alerts.sync(bridge.computers().len());
        alerts::look(app, &alerts.notifier, &mut Default::default()).await;
    }
    let answer = bridge
        .call(
            &computer.id,
            "approvals.respond".into(),
            json!({"id": id, "approve": true}),
        )
        .await
        .map_err(|error| error.message)?;
    if answer["found"] == true {
        Ok(())
    } else {
        Err("the computer did not know the request".into())
    }
}

/// The id of the first request waiting on `computer`, once the link is up and there is one.
async fn waiting_approval(bridge: &Bridge, computer: &ComputerView) -> Result<Value, String> {
    let mut last = String::from("no request is waiting");
    for _ in 0..ATTEMPTS {
        match bridge
            .call(&computer.id, "approvals.list".into(), json!({}))
            .await
        {
            Ok(listed) if listed["approvals"][0]["id"].is_u64() => {
                return Ok(listed["approvals"][0]["id"].clone());
            }
            Ok(_) => {}
            Err(error) => last = error.message,
        }
        tokio::time::sleep(PAUSE).await;
    }
    Err(last)
}
