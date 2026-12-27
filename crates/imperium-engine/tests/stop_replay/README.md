# Optional reconsideration replay

`cargo test --locked -p imperium-engine --test stop_replay`

A test contract for offering one reconsideration before a turn stops. The App is unchanged and no
default changes. All coverage is simulated; no host capability or receiver parity is verified, so
this route stays offline.

- `compose.rs`: one `app-stop-replay/1` sequence over the H-STOP-REVIEW outcomes and the
  H-STOP-METER export format (`app-stop-meter/1`). The meter writes its export at run time, so the
  replay reads a scripted export in that format.
- `ledger.rs`: offers, lineage and attempts; each physical charge counts once.
- `decide.rs`: skip against one fixed offer under a common deadline.
- `buffer.rs`: drafts stay unseen until everything is rechecked at delivery.
- `effects.rs`: a mock receiver that commits each operation at most once.

## Missing

The pinned R-STOP verdict vectors (Ratio commit `650021ba`) are not in this folder. Until they are
copied here unchanged with their SHA-256 sums, no verdict is composed, no byte check covers them and
the composed sequence always reports them as a blocker. No substitute vectors are written.
