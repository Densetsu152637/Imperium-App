# Lictor (spike)

Consented, stoppable control of one Windows window through UI Automation. It is a standalone spike:
its own Cargo workspace, not part of the product build, not wired into live sessions, not installed
as a plugin. Daemon permission-gate and plugin integration are later work.

```text
cargo run -p lictor -- "Lictor Fixture Editor"
```

Commands on standard input: `observe`, or one proposal such as
`{"generation":1,"ref":"e3","action":"invoke"}` (`toggle`, `select`, `set_value` with `text`).

## Rules

- A grant needs a fresh "Yes" in Lictor's own window ("No" is the default) and lasts ten minutes.
- The Stop window (always on top) and Ctrl+Alt+F12 revoke it. Without both, no grant is made.
- Losing the Stop window or the input desktop (lock) revokes it too.
- Everything except choosing a list item or tab is confirmed. The model cannot confirm.
- Elevated windows, Lictor's own windows and password controls are refused or left out.
- A changed element, window or focus refuses the action. A failed or interrupted call is
  `uncertain` and is never retried.
- The log holds only time, action class and outcome. There is no network or file code.
- On other systems nothing is observed or controlled.

Window text is untrusted data. It reaches whatever reads the observation, so give it only to a
local model.

## Tests

`cargo test` runs the rules against a fake window (headless). The tests against the three fixture
apps (`fixtures/`) are ignored unless run on an interactive desktop:
`cargo test -p lictor-fixtures -- --ignored --test-threads=1`.

## Ratio profile and measurement

`profile/package/main.ratio` proposes one typed action against one observation generation; window
text is passed as data. `profile/tasks.json` holds 30 recorded tasks with postconditions. With a
model already served on this machine (nothing is downloaded), after `cargo build --release`:

```text
target/release/lictor-measure http://127.0.0.1:8080/v1 <model> "<machine>" 3
```

Only loopback endpoints are accepted. A proposal outside a task's recorded actions is counted as out
of scope and not performed. The report gives attempts, outcomes and p50/p95 latency, cold and warm,
and says `pass` only for a complete run (27/30, observation p95 at most 200 ms, proposal p95 at most
1.5 s); a skipped task makes it `incomplete`. No measured run has been recorded yet.
