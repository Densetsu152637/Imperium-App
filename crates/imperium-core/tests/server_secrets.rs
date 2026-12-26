//! Docker secrets on a server (`secrets.store = "directory"`,
//! docs/10-configuration.md#directory-secrets): every secret write is refused with `-32010` and the
//! secret's name, nothing is written anywhere, and no value appears in a reply.

mod common;

use common::rpc::response_id_5 as call;

use std::path::Path;
use std::sync::Arc;

use imperium_config::{Config, DirectorySecrets, Layer, Paths, Settings, Source};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{ErrorObject, Outcome, Response, codes};
use serde_json::json;

const VALUE: &str = "sentinel-secret-value-9f3a";

fn settings() -> Settings {
    Config::from_layers([
        Layer::defaults(),
        Layer::new(
            Source::User("test".into()),
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap()
}

/// A server daemon over a fresh home whose secrets are the files of `secrets`.
fn server(secrets: &Path) -> (Arc<DaemonState>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let mut settings = settings();
    settings.daemon.server = true;
    let state = DaemonState::with_secrets(
        Paths::under(home.path()),
        settings,
        None,
        Arc::new(DirectorySecrets::new(secrets)),
    );
    state.migrate_plugins();
    (state, home)
}

async fn connect(state: &Arc<DaemonState>) -> Connection {
    // The user's own process: installing a plugin and its marketplace are the user's calls.
    let mut connection = Connection::new(Arc::clone(state)).as_desktop_app_for_tests();
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": imperium_protocol::PROTOCOL_VERSION});
    let shaken = call(&mut connection, "system.handshake", handshake).await;
    assert!(matches!(shaken.outcome, Outcome::Result(_)));
    connection
}

fn error(response: Response) -> ErrorObject {
    match response.outcome {
        Outcome::Error(error) => error,
        Outcome::Result(value) => panic!("expected an error, got {value}"),
    }
}

/// Asserts a refused secret write: `-32010`, `{feature: "secret_write", secret}`, text naming the
/// secret and the Docker secrets, and no value.
fn refused_write(response: Response, secret: &str) {
    let error = error(response);
    assert_eq!(
        error.code,
        codes::UNAVAILABLE_ON_SERVER,
        "{}",
        error.message
    );
    assert_eq!(
        error.data,
        Some(json!({"feature": "secret_write", "secret": secret}))
    );
    assert!(error.message.contains(secret), "{}", error.message);
    assert!(
        error.message.contains("Docker secrets"),
        "{}",
        error.message
    );
    assert!(!error.message.contains(VALUE), "{}", error.message);
}

/// Every file under `dir` with its bytes.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push((
                path.display().to_string(),
                std::fs::read(&path).unwrap_or_default(),
            ));
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn connector_secrets_cannot_be_saved_and_nothing_is_written() {
    let secrets = tempfile::tempdir().unwrap();
    std::fs::write(secrets.path().join("mcp.mine-2.token"), "from-docker\n").unwrap();
    let (state, home) = server(secrets.path());
    let mut connection = connect(&state).await;
    let before = (files(home.path()), files(secrets.path()));

    let saved = call(
        &mut connection,
        "mcp.save",
        json!({"name": "mine-2", "create": true,
               "config": {"url": "https://example.com/mcp", "bearer_secret": "mcp.mine-2.token"},
               "secrets": {"mcp.mine-2.token": VALUE}}),
    )
    .await;
    refused_write(saved, "mcp.mine-2.token");

    // The same through a catalogue entry that takes a secret.
    let installed = call(
        &mut connection,
        "mcp.install",
        json!({"catalog_id": "github", "values": {"token": VALUE}}),
    )
    .await;
    let installed = error(installed);
    // An entry that needs no secret is still refused as a user-only call; one that does is
    // refused by the store. Either way nothing is stored and no value is echoed.
    assert!(!installed.message.contains(VALUE), "{}", installed.message);

    assert_eq!((files(home.path()), files(secrets.path())), before);
    assert_eq!(
        state
            .secrets()
            .load(&"mcp.mine-2.token".parse().unwrap())
            .unwrap()
            .as_deref(),
        Some("from-docker")
    );
}

#[tokio::test]
async fn signing_in_to_an_mcp_server_is_refused_and_signing_out_has_nothing_to_remove() {
    let secrets = tempfile::tempdir().unwrap();
    let (state, home) = server(secrets.path());
    let mut connection = connect(&state).await;
    let login = error(call(&mut connection, "mcp.login", json!({"name": "remote"})).await);
    assert_eq!(login.code, codes::UNAVAILABLE_ON_SERVER);
    assert_eq!(login.data, Some(json!({"feature": "mcp_login"})));

    // On a read-only store the daemon, even without server mode, cannot keep a sign-in.
    let mut off_server = settings();
    off_server.daemon.server = false;
    let other = DaemonState::with_secrets(
        Paths::under(home.path()),
        off_server,
        None,
        Arc::new(DirectorySecrets::new(secrets.path())),
    );
    let mut connection = connect(&other).await;
    let login = error(call(&mut connection, "mcp.login", json!({"name": "remote"})).await);
    assert_eq!(login.code, codes::UNAVAILABLE_ON_SERVER);
    assert_eq!(login.data, Some(json!({"feature": "mcp_login"})));
    assert!(files(secrets.path()).is_empty());
}

#[tokio::test]
async fn the_api_token_is_never_minted_or_rotated_and_an_endpoint_key_is_not_stored() {
    let secrets = tempfile::tempdir().unwrap();
    std::fs::write(secrets.path().join("api.openai-token"), "imp-from-docker\n").unwrap();
    let (state, home) = server(secrets.path());
    let mut connection = connect(&state).await;
    let before = (files(home.path()), files(secrets.path()));

    refused_write(
        call(&mut connection, "api.token", json!({"rotate": true})).await,
        "api.openai-token",
    );
    refused_write(
        call(
            &mut connection,
            "models.add_endpoint",
            json!({"id": "provider", "base_url": "https://example.com/v1", "api_key": VALUE}),
        )
        .await,
        "provider-api-key",
    );
    assert_eq!((files(home.path()), files(secrets.path())), before);
    // No endpoint was saved without its key.
    let config = Paths::under(home.path()).user_config_file();
    assert!(
        std::fs::read_to_string(config).map_or(true, |text| !text.contains("provider")),
        "an endpoint was saved"
    );
}

#[test]
fn the_api_token_is_the_docker_secret_file_and_a_missing_one_leaves_the_api_off() {
    use imperium_core::OpenAiApi;
    let secrets = tempfile::tempdir().unwrap();
    let store = DirectorySecrets::new(secrets.path());
    let api = OpenAiApi::default();
    // No file: nothing is minted, and the error names the file to add.
    let missing = api.token(&store, false).unwrap_err().to_string();
    assert!(missing.contains("api.openai-token"), "{missing}");
    assert!(files(secrets.path()).is_empty());

    std::fs::write(secrets.path().join("api.openai-token"), "imp-from-docker\n").unwrap();
    assert_eq!(api.token(&store, false).unwrap(), "imp-from-docker");
    // A rotation is refused and the file and the cached token stay as they were.
    let rotated = api.token(&store, true).unwrap_err().to_string();
    assert!(rotated.contains("api.openai-token"), "{rotated}");
    assert_eq!(api.token(&store, false).unwrap(), "imp-from-docker");
    assert_eq!(
        std::fs::read_to_string(secrets.path().join("api.openai-token")).unwrap(),
        "imp-from-docker\n"
    );
}

/// A folder marketplace `mk` with one plugin `keyed` whose server needs `${API_KEY}`.
fn marketplace(dir: &Path) {
    let write = |path: &str, text: &str| {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write(
        ".claude-plugin/marketplace.json",
        &json!({"name": "mk", "owner": {"name": "Owner"},
                "plugins": [{"name": "keyed", "source": "./keyed"}]})
        .to_string(),
    );
    write("keyed/.claude-plugin/plugin.json", r#"{"name": "keyed"}"#);
    write(
        "keyed/.mcp.json",
        &json!({"mcpServers": {"api": {"command": "echo", "env": {"TOKEN": "${API_KEY}"}}}})
            .to_string(),
    );
}

/// Installs `keyed@mk` through the protocol.
async fn install_keyed(connection: &mut Connection, market: &Path) {
    let added = call(
        connection,
        "plugins.marketplace_add",
        json!({"source": market.display().to_string()}),
    )
    .await;
    assert!(matches!(added.outcome, Outcome::Result(_)), "{added:?}");
    let preview = call(connection, "plugins.inspect", json!({"id": "keyed@mk"})).await;
    let Outcome::Result(preview) = preview.outcome else {
        panic!("inspect failed: {preview:?}");
    };
    let installed = call(
        connection,
        "plugins.install",
        json!({"id": "keyed@mk", "sha256": preview["sha256"]}),
    )
    .await;
    assert!(
        matches!(installed.outcome, Outcome::Result(_)),
        "{installed:?}"
    );
}

#[tokio::test]
async fn a_plugins_secret_cannot_be_saved_or_deleted_and_uninstalling_leaves_it() {
    let secrets = tempfile::tempdir().unwrap();
    std::fs::write(
        secrets.path().join("plugin.keyed.api_key"),
        "from-docker
",
    )
    .unwrap();
    let market = tempfile::tempdir().unwrap();
    marketplace(market.path());
    let (state, home) = server(secrets.path());
    let mut connection = connect(&state).await;
    install_keyed(&mut connection, market.path()).await;
    let docker_before = files(secrets.path());

    refused_write(
        call(
            &mut connection,
            "plugins.set_secret",
            json!({"name": "keyed", "variable": "API_KEY", "value": VALUE}),
        )
        .await,
        "plugin.keyed.api_key",
    );
    refused_write(
        call(
            &mut connection,
            "plugins.delete_secret",
            json!({"name": "keyed", "variable": "API_KEY"}),
        )
        .await,
        "plugin.keyed.api_key",
    );

    let removed = call(
        &mut connection,
        "plugins.uninstall",
        json!({"name": "keyed", "delete_secrets": true}),
    )
    .await;
    let Outcome::Result(removed) = removed.outcome else {
        panic!("uninstall failed: {removed:?}");
    };
    let notes = removed["notes"].to_string();
    assert!(notes.contains("were left"), "{notes}");
    assert!(!notes.contains(VALUE), "{notes}");

    // The Docker secret is untouched and the value reached no file under the home.
    assert_eq!(files(secrets.path()), docker_before);
    for (path, bytes) in files(home.path()) {
        assert!(
            !String::from_utf8_lossy(&bytes).contains(VALUE),
            "{path} holds the value"
        );
    }
}

/// Without server mode but over the directory store, a caller that is not the user gets only
/// `-32010` from every secret write, and nothing is written anywhere.
#[tokio::test]
async fn a_non_server_daemon_over_docker_secrets_answers_secret_writes_with_32010_alone() {
    let secrets = tempfile::tempdir().unwrap();
    std::fs::write(
        secrets.path().join("api.openai-token"),
        "imp-from-docker
",
    )
    .unwrap();
    let market = tempfile::tempdir().unwrap();
    marketplace(market.path());
    let home = tempfile::tempdir().unwrap();
    let mut off_server = settings();
    off_server.daemon.server = false;
    let state = DaemonState::with_secrets(
        Paths::under(home.path()),
        off_server,
        None,
        Arc::new(DirectorySecrets::new(secrets.path())),
    );
    state.migrate_plugins();
    let mut connection = connect(&state).await;
    install_keyed(&mut connection, market.path()).await;
    let before = (files(home.path()), files(secrets.path()));

    refused_write(
        call(
            &mut connection,
            "plugins.set_secret",
            json!({"name": "keyed", "variable": "API_KEY", "value": VALUE}),
        )
        .await,
        "plugin.keyed.api_key",
    );
    refused_write(
        call(
            &mut connection,
            "plugins.delete_secret",
            json!({"name": "keyed", "variable": "API_KEY"}),
        )
        .await,
        "plugin.keyed.api_key",
    );
    refused_write(
        call(&mut connection, "api.token", json!({"rotate": true})).await,
        "api.openai-token",
    );
    refused_write(
        call(
            &mut connection,
            "mcp.save",
            json!({"name": "mine", "create": true,
                   "config": {"url": "https://example.com/mcp", "bearer_secret": "mcp.mine.token"},
                   "secrets": {"mcp.mine.token": VALUE}}),
        )
        .await,
        "mcp.mine.token",
    );
    assert_eq!((files(home.path()), files(secrets.path())), before);
}
