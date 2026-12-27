# Lictor (spike)

Consented, stoppable control of one Windows window through UI Automation. It is a standalone spike:
its own Cargo workspace, not part of the product build, not wired into live sessions, not installed
as a plugin. Daemon permission-gate and plugin integration are later work.

```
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
