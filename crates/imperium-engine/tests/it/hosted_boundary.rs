//! What talks to a model outside this computer, listed. Every client for a model is made in
//! `hosted::client_for` and every embedding request in `Hosted::embed`, where memory the user
//! keeps on this computer and secrets are left out. A file that starts to talk to a model, or to
//! any server, by itself fails here until it goes through them or says below why it need not.

use std::path::{Path, PathBuf};

/// The files that make a client, name a model's route or post to a server, and why each may.
const KNOWN: &[(&str, &str)] = &[
    // The filter itself, and what it hands requests to.
    ("imperium-engine/src/hosted.rs", "the filter"),
    ("imperium-models/src/anthropic/mod.rs", "a client"),
    ("imperium-models/src/chat/mod.rs", "a client"),
    ("imperium-models/src/client.rs", "the registry of clients"),
    ("imperium-models/src/embed.rs", "the embedding client"),
    ("imperium-models/src/imperium.rs", "a client"),
    ("imperium-models/src/llamacpp.rs", "a client"),
    // Clients handed to sessions, which call them through the filter.
    (
        "imperium-core/src/eval.rs",
        "registers an evaluation's clients",
    ),
    (
        "imperium-core/src/state/create.rs",
        "registers a session's clients",
    ),
    // Models on this computer only.
    ("imperium-core/src/bench.rs", "a leased local model"),
    ("imperium-core/src/local/tune.rs", "a leased local model"),
    ("imperium-core/src/model_check.rs", "a leased local model"),
    (
        "imperium-core/src/pool/infer.rs",
        "a leased local model, for a paired computer",
    ),
    ("imperium-local/src/process/server.rs", "the local server"),
    // Fixed or outside text: nothing of a session or of memory is in it.
    (
        "imperium-cli/src/commands/auto_mode.rs",
        "the evaluation's own cases",
    ),
    (
        "imperium-core/src/onboarding/probe.rs",
        "a fixed probe of a key",
    ),
    (
        "imperium-core/src/openai/chat.rs",
        "another program's own request, passed on",
    ),
    (
        "imperium-core/src/openai/mod.rs",
        "the route served to other programs",
    ),
    ("imperium-cloud-client/src/lib.rs", "the names of routes"),
    // Servers that are not chat models: account, tools, hooks and media, each with its own rules.
    ("imperium-core/src/cloud/mod.rs", "the account"),
    ("imperium-extensions/src/hooks/run.rs", "the user's hooks"),
    ("imperium-mcp/src/client.rs", "MCP servers"),
    ("imperium-mcp/src/oauth/discovery.rs", "MCP sign-in"),
    ("imperium-mcp/src/oauth/source.rs", "MCP sign-in"),
    ("imperium-mcp/src/oauth/token.rs", "MCP sign-in"),
    ("imperium-media/src/image.rs", "media tools"),
    ("imperium-media/src/lib.rs", "media tools"),
    ("imperium-media/src/speech.rs", "media tools"),
    ("imperium-media/src/video.rs", "media tools"),
    ("imperium-web/src/search.rs", "web search"),
    (
        "imperium-engine/src/agent/delegation/controls.rs",
        "the agents' board, not a server",
    ),
];

const SIGNS: &[&str] = &[
    "chat/completions\"",
    "/v1/messages",
    "embed::embed(",
    "ChatClients::default()",
    "OpenAiCompatible::new",
    "AnthropicMessages::new",
    "LlamaCpp::new",
    "ImperiumClient::new",
    ".post(",
    // Text prepared for a model elsewhere by itself has only its secrets masked.
    "mask_hosted(",
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The code of a file: without its comment lines and its test modules, wherever they stand. A
/// `mod tests;` is a file of its own and hides nothing after it.
fn code(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.lines().collect();
    let mut code = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        if line.trim() == "#[cfg(test)]" {
            let item = (at + 1..lines.len()).find(|n| !lines[*n].trim_start().starts_with("#["));
            if let Some(item) = item
                && lines[item].split_whitespace().any(|word| word == "mod")
                && lines[item].trim_end().ends_with('{')
            {
                // rustfmt closes a module at the indentation of its first line.
                let indent = lines[item].len() - lines[item].trim_start().len();
                let close = format!("{}}}", " ".repeat(indent));
                at = (item..lines.len())
                    .find(|n| lines[*n] == close)
                    .expect("a test module that ends")
                    + 1;
                continue;
            }
        }
        if !line.trim_start().starts_with("//") {
            code.push(line);
        }
        at += 1;
    }
    code.join("\n")
}

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn nothing_talks_to_a_model_beside_the_filter() {
    let root = crates();
    let mut files = Vec::new();
    for krate in std::fs::read_dir(&root).unwrap().flatten() {
        sources(&krate.path().join("src"), &mut files);
    }
    let mut unknown = Vec::new();
    let mut seen = Vec::new();
    for file in files {
        let name = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if name.contains("test") || name.contains("-fake/") {
            continue;
        }
        let code = code(&std::fs::read_to_string(&file).unwrap());
        let Some(sign) = SIGNS.iter().find(|sign| code.contains(**sign)) else {
            continue;
        };
        if KNOWN.iter().any(|(known, _)| *known == name) {
            seen.push(name);
        } else {
            unknown.push(format!("{name}: {sign}"));
        }
    }
    assert!(
        unknown.is_empty(),
        "these talk to a server by themselves; a request to a model goes through \
         imperium_engine::model_client or imperium_engine::embed: {unknown:#?}"
    );
    let gone: Vec<_> = KNOWN
        .iter()
        .filter(|(known, _)| !seen.iter().any(|name| name == known))
        .collect();
    assert!(gone.is_empty(), "take these off the list: {gone:?}");
}

/// In the engine a client is built in one function, and the filter is put on in the same.
#[test]
fn the_engine_builds_a_client_in_one_place() {
    let src = crates().join("imperium-engine/src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    let builds: Vec<String> = files
        .iter()
        .filter(|file| code(&std::fs::read_to_string(file).unwrap()).contains("clients.build("))
        .map(|file| file.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(builds, ["hosted.rs"]);
}

#[test]
fn a_test_module_hides_no_code_after_it() {
    let text = "a();\n#[cfg(test)]\nmod tests;\n\nfn b() { http.post(url) }\n\
                #[cfg(test)]\nmod more {\n    fn c() { hidden() }\n}\nd();\n";
    let code = code(text);
    assert!(code.contains(".post(") && code.contains("d();"), "{code}");
    assert!(!code.contains("hidden"), "{code}");
}
