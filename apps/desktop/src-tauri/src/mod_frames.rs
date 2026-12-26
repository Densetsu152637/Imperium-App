//! The `imperium-mod` protocol: the page UI mod frames load from, and the modules of trusted mods
//! the app's own window runs.
//!
//! **Frames.** The app's content security policy allows no inline scripts, and a `srcdoc` frame
//! inherits it, so a mod could never run there. Instead each frame loads this page from the
//! `imperium-mod` protocol, which carries a policy of its own (inline scripts and `data:` modules,
//! nothing from the network), and the app hands it the frame's document over postMessage. The
//! frame stays sandboxed with an opaque origin, so the mod still cannot reach the app, the daemon
//! token, or other mods.
//!
//! **Trusted modules.** The app's policy lets the main window run scripts from its own origin and
//! from `/trusted/` on this protocol, nothing else. A module is served there only after
//! [`mod_load_trusted`] had the daemon check it at load (`mods.load_trusted`: the approval record,
//! the folder's hash, and the operating system's prompt), and only the source the daemon answered,
//! at `/trusted/<id>/<sha256>.js` for exactly that hash, and only until a later check of that mod
//! fails or is refused. A mod the daemon did not vouch for in this run of the app (or has since
//! refused) gets a 404, so no other mod's code reaches the main window by this path,
//! and the module is answered with CORS only to the app's own origin, so a sandboxed frame (whose
//! origin is opaque) cannot fetch it either.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Mutex;

use imperium_protocol::methods::{ModLoadTrusted, ModLoadTrustedParams, ModLoadTrustedResult};
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Runtime, WebviewWindow};

use crate::plugin_approval::{Guard, connect, own_window};
use crate::runtime_call::attached_daemon_is_local;

pub const SCHEME: &str = "imperium-mod";

/// The path prefix of trusted modules; the app's policy (`script-src` in tauri.conf.json) names it.
const TRUSTED_PREFIX: &str = "/trusted/";

/// What a mod frame may load: its own inline scripts, styles and `data:` modules and images, and
/// WebAssembly (`wasm-unsafe-eval`, for pet behaviours). That makes WebAssembly available to all of
/// a mod's JavaScript, not only to behaviours, and adds the engine as attack surface; the frame still
/// has no network and an opaque origin. The behaviour host's checks guard against runaway
/// behaviours, not against a malicious mod, which can already run any JavaScript here.
const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval' data:; \
    style-src 'unsafe-inline'; img-src data: blob:; font-src data:";

/// Waits for the document from the app (only from the window that embeds it), then becomes it.
const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"></head><body><script>
addEventListener("message", function load(message) {
  if (message.source !== parent || !message.data || message.data.kind !== "imperium.frame") return;
  removeEventListener("message", load);
  document.open();
  document.write(message.data.html);
  document.close();
});
parent.postMessage({ kind: "imperium.frame-ready" }, "*");
</script></body></html>"#;

/// The modules the daemon vouched for in this run of the app: by mod id, the content hash it
/// checked and the entry module's source it answered.
#[derive(Default)]
pub struct TrustedMods {
    modules: Mutex<HashMap<String, (String, String)>>,
}

impl TrustedMods {
    fn insert(&self, id: &str, sha256: &str, source: String) {
        self.modules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), (sha256.to_ascii_lowercase(), source));
    }

    /// Stops serving mod `id`: a later check refused it, so what an earlier one vouched for is
    /// no longer the daemon's word.
    fn remove(&self, id: &str) {
        self.modules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    /// Records the outcome of a load check of `id` at `sha256`: a module the daemon vouched for
    /// (an answer for that mod and content) is kept and its path answered; any failure or
    /// refusal drops whatever was kept for `id`, so the app's window cannot import it again.
    fn settle(
        &self,
        id: &str,
        sha256: &str,
        answer: Result<ModLoadTrustedResult, String>,
    ) -> Result<String, String> {
        let checked = answer
            .and_then(|answer| vouched(&answer.id, &answer.sha256, id, sha256).map(|()| answer));
        match checked {
            Ok(answer) => {
                self.insert(id, sha256, answer.source);
                Ok(module_path(id, sha256))
            }
            Err(error) => {
                self.remove(id);
                Err(error)
            }
        }
    }

    /// The source for `/trusted/<id>/<sha256>.js`, if that is what the daemon vouched for.
    fn source(&self, path: &str) -> Option<String> {
        let (id, sha256) = trusted_path(path)?;
        let modules = self.modules.lock().unwrap_or_else(|e| e.into_inner());
        let (known, source) = modules.get(id)?;
        (*known == sha256.to_ascii_lowercase()).then(|| source.clone())
    }
}

/// The id and hash of a trusted module's path, `/trusted/<id>/<sha256>.js`: an id of letters,
/// digits, `.`, `_` and `-`, and 64 hex digits.
fn trusted_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix(TRUSTED_PREFIX)?;
    let (id, file) = rest.split_once('/')?;
    let sha256 = file.strip_suffix(".js")?;
    let id_ok = !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let sha_ok = sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit());
    (id_ok && sha_ok).then_some((id, sha256))
}

/// The path the webview imports a trusted module from (relative to the protocol's root).
fn module_path(id: &str, sha256: &str) -> String {
    format!("trusted/{id}/{}.js", sha256.to_ascii_lowercase())
}

/// Whether `origin` is the app's own page: the bundled app's origin on each platform, and the
/// development server's in a debug build.
fn app_origin(origin: &str) -> bool {
    matches!(
        origin,
        "tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost"
    ) || (cfg!(debug_assertions) && origin == "http://localhost:1420")
}

/// Serves the protocol: a trusted module the daemon vouched for at its own path, a 404 for any
/// other path under `/trusted/`, and the frame page for everything else.
pub fn serve<R: Runtime>(
    app: &AppHandle<R>,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    use tauri::Manager;

    let path = request.uri().path();
    if path.starts_with(TRUSTED_PREFIX) {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .filter(|origin| app_origin(origin))
            .map(str::to_string);
        let source = app.state::<TrustedMods>().source(path);
        return trusted_response(source, origin);
    }
    frame_page()
}

/// A trusted module's response: the source with CORS for the app's origin, or a 404.
fn trusted_response(
    source: Option<String>,
    origin: Option<String>,
) -> Response<Cow<'static, [u8]>> {
    let Some(source) = source else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CACHE_CONTROL, "no-store")
            .body(Cow::Borrowed(&b""[..]))
            .expect("a fixed response is always valid");
    };
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, "text/javascript; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::VARY, "Origin");
    if let Some(origin) = origin {
        response = response.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    response
        .body(Cow::Owned(source.into_bytes()))
        .expect("a module response is always valid")
}

/// The frame page, for any path outside `/trusted/`.
fn frame_page() -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_SECURITY_POLICY, POLICY)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Cow::Borrowed(PAGE.as_bytes()))
        .expect("a fixed response is always valid")
}

/// Has the daemon check a trusted mod at load (`mods.load_trusted`, through the app's own
/// connection on the local socket, which may raise the operating system's prompt) and, when it
/// vouches for `sha256`, serves the source it answered at the path this returns. Only the main
/// window and the detached panels may call it.
#[tauri::command]
pub async fn mod_load_trusted<R: Runtime>(
    window: WebviewWindow<R>,
    app: AppHandle<R>,
    guard: tauri::State<'_, Guard>,
    trusted: tauri::State<'_, TrustedMods>,
    id: String,
    sha256: String,
    daemon: String,
) -> Result<String, String> {
    if !own_window(window.label()) {
        return Err("mods are loaded only into the app's own windows".into());
    }
    // Another daemon's window is refused before anything is sent, and settled like any refusal.
    let answer = match attached_daemon_is_local(&window, &daemon) {
        Ok(()) => check_at_daemon(&app, &guard, &id, &sha256).await,
        Err(refused) => Err(refused),
    };
    trusted.settle(&id, &sha256, answer)
}

/// Asks the daemon on this computer's local socket to check mod `id` at `sha256`.
async fn check_at_daemon<R: Runtime>(
    app: &AppHandle<R>,
    guard: &Guard,
    id: &str,
    sha256: &str,
) -> Result<ModLoadTrustedResult, String> {
    if let Some(variable) = guard.refused() {
        return Err(format!(
            "{variable} is set in this app's environment, which could change what the app loads: \
             start Imperium without it. Nothing was loaded."
        ));
    }
    let mut client = connect(app.package_info().version.to_string()).await?;
    // The daemon's answer can wait on the operating system's prompt.
    tokio::time::timeout(
        std::time::Duration::from_secs(300),
        client.call::<ModLoadTrusted>(ModLoadTrustedParams {
            id: id.to_string(),
            sha256: sha256.to_string(),
        }),
    )
    .await
    .map_err(|_| format!("the check of {id} did not answer in time"))?
    .map_err(|error| error.to_string())
}

/// `Ok` when the daemon's answer is for the mod and content that were asked about.
fn vouched(answered_id: &str, answered_sha: &str, id: &str, sha256: &str) -> Result<(), String> {
    if answered_id == id && answered_sha.eq_ignore_ascii_case(sha256) {
        Ok(())
    } else {
        Err(format!(
            "the daemon answered for {answered_id} {answered_sha}, not {id} {sha256}: nothing was loaded"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_frame_page_carries_its_own_policy() {
        let response = frame_page();
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(policy.contains("script-src 'unsafe-inline' 'wasm-unsafe-eval' data:"));
        assert!(!policy.contains("connect-src"), "the frame has no network");
        assert!(policy.starts_with("default-src 'none'"));
        assert!(
            std::str::from_utf8(response.body())
                .unwrap()
                .contains("imperium.frame-ready")
        );
    }

    /// Only what the daemon vouched for is served, at the path for exactly its hash; any other
    /// mod, hash or path under `/trusted/` is a 404.
    #[test]
    fn only_a_module_the_daemon_vouched_for_is_served() {
        let trusted = TrustedMods::default();
        let path = format!("/{}", module_path("demo", &HASH.to_uppercase()));
        assert_eq!(path, format!("/trusted/demo/{HASH}.js"));
        assert_eq!(trusted.source(&path), None, "nothing vouched for yet");
        trusted.insert("demo", HASH, "export default 1;".into());
        assert_eq!(trusted.source(&path).as_deref(), Some("export default 1;"));
        let other_hash = format!("/trusted/demo/{}.js", "f".repeat(64));
        for refused in [
            other_hash.as_str(),
            "/trusted/other/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.js",
            "/trusted/demo/short.js",
            "/trusted/../demo.js",
            "/trusted/demo",
            "/trusted/.hidden/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.js",
        ] {
            assert_eq!(trusted.source(refused), None, "{refused}");
        }
        let missing = trusted_response(None, Some("tauri://localhost".into()));
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    /// The module is shared with the app's own origin only, never a sandboxed frame's (`null`).
    #[test]
    fn a_trusted_module_is_shared_only_with_the_apps_origin() {
        assert!(app_origin("tauri://localhost"));
        assert!(app_origin("http://tauri.localhost"));
        assert!(!app_origin("null"));
        assert!(!app_origin("http://imperium-mod.localhost"));
        assert!(!app_origin("https://example.com"));
        let served = trusted_response(Some("x".into()), Some("http://tauri.localhost".into()));
        assert_eq!(
            served.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "http://tauri.localhost"
        );
        assert_eq!(
            served.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        let to_a_frame = trusted_response(Some("x".into()), None);
        assert!(
            to_a_frame
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    /// A module stays servable only while the daemon still vouches for it: a later check that
    /// fails, refuses, or answers for other content drops it.
    #[test]
    fn a_later_refusal_drops_a_module_vouched_for_earlier() {
        let trusted = TrustedMods::default();
        let path = format!("/trusted/demo/{HASH}.js");
        let answer = |id: &str, sha256: &str| ModLoadTrustedResult {
            id: id.into(),
            sha256: sha256.into(),
            source: "export default 1;".into(),
            prompted: true,
        };
        let refusals: [Result<ModLoadTrustedResult, String>; 2] = [
            Err("trust was not granted: cancelled".into()),
            Ok(answer("demo", &"f".repeat(64))),
        ];
        for refusal in refusals {
            assert_eq!(
                trusted.settle("demo", HASH, Ok(answer("demo", HASH))),
                Ok(module_path("demo", HASH))
            );
            assert_eq!(trusted.source(&path).as_deref(), Some("export default 1;"));
            assert!(trusted.settle("demo", HASH, refusal).is_err());
            assert_eq!(trusted.source(&path), None, "no longer served");
        }
        // Another mod's refusal leaves this one alone.
        trusted
            .settle("demo", HASH, Ok(answer("demo", HASH)))
            .unwrap();
        assert!(
            trusted
                .settle("other", HASH, Err("refused".into()))
                .is_err()
        );
        assert!(trusted.source(&path).is_some());
    }

    #[test]
    fn an_answer_for_another_mod_or_content_loads_nothing() {
        assert!(vouched("demo", &HASH.to_uppercase(), "demo", HASH).is_ok());
        assert!(vouched("other", HASH, "demo", HASH).is_err());
        assert!(vouched("demo", &"f".repeat(64), "demo", HASH).is_err());
    }

    /// The window's policy runs scripts from the app and from `/trusted/` on this protocol only,
    /// and still frames mod pages.
    #[test]
    fn the_windows_policy_names_only_the_trusted_path() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        let script = csp
            .split(';')
            .map(str::trim)
            .find(|directive| directive.starts_with("script-src "))
            .expect("a script-src");
        let sources: Vec<&str> = script.split_whitespace().skip(1).collect();
        assert_eq!(
            sources,
            [
                "'self'",
                "imperium-mod://localhost/trusted/",
                "http://imperium-mod.localhost/trusted/",
                "https://imperium-mod.localhost/trusted/",
            ]
        );
        assert!(csp.contains("frame-src imperium-mod:"));
    }
}
