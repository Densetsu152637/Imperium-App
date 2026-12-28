# App replay against the completion reserve

`cargo test --locked -p imperium-engine --test it stop_meter::`

Every file here except `app.rs`, `meter.rs`, `records.rs`, `vectors.rs`, this file and
`.gitattributes` is copied unchanged from Ratio commit `a698bd30`
(`crates/ratio-eval/tests/finish_reserve/`), because the pinned Ratio release predates it.
`SHA256SUMS` is Ratio's; `VENDORED.sha256` covers the other copied files.

The App side observes physical sends at a scripted endpoint and judges them with a test-side
meter. Records are written to `$CARGO_TARGET_TMPDIR/stop_meter/*.jsonl`. This is CPU
conformance only, and the App is unchanged.

Non-conforming: a preflight summary is sent without admitting the chat that needs it; after a
cancel the next request is sent with no verified resolution; a request with no `max_tokens` or
thinking control has unverified direct mode.

Unsupported or not covered: embeddings, the retry schedule, the resend after a server's context
refusal, delayed cancel acknowledgement, sibling admission inside the App, pricing a server's
chat template, and any proof of a device stop.
