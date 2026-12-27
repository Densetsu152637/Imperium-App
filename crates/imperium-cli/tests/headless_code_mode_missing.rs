//! `--flag code_mode=on` without the worker binary. Its own test binary: the launcher is looked
//! for once per process.

use std::sync::Arc;

use clap::Parser;
use imperium_cli::client::Client;
use imperium_cli::eval::{RunArgs, run};
use imperium_config::{Config, Layer, Paths};
use imperium_core::{AccessToken, DaemonState};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::Peer;
use tokio::net::TcpListener;

#[derive(Parser)]
struct Args {
    #[command(flatten)]
    run: RunArgs,
}

#[tokio::test]
async fn a_run_without_the_worker_fails_naming_it() {
    imperium_core::code_mode::testing::set_worker("no-such-worker".into());
    let data = tempfile::tempdir().unwrap();
    let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
    let state = DaemonState::with_secrets(
        Paths::under(data.path()),
        settings,
        None,
        Arc::new(imperium_config::MemorySecrets::new()),
    );
    state.allow_eval_over_tcp();
    state.allow_eval_as_user_over_tcp();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let token = AccessToken::generate().unwrap();
    let endpoint = DaemonEndpoint {
        url: format!("ws://{}/rpc", listener.local_addr().unwrap()),
        token: token.as_str().to_string(),
        pid: std::process::id(),
        socket: None,
        protocol: PROTOCOL_VERSION,
    };
    tokio::spawn(imperium_core::serve(
        listener,
        token,
        state,
        std::future::pending(),
    ));
    let peer = Peer {
        name: "imperium-cli".into(),
        version: "0".into(),
    };
    let mut client = Client::connect(&endpoint, peer).await.unwrap();
    let list = ["run", "--print-prompt", "--flag", "code_mode=on"];
    let message = match run(&mut client, Args::parse_from(list).run).await {
        Ok(outcome) => outcome.json.to_string(),
        Err(error) => format!("{error:#}"),
    };
    assert!(message.contains("IMPERIUM_SCRIPT_WORKER"), "{message}");
}
