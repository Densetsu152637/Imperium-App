# Optional reconsideration replay

`cargo test --locked -p imperium-engine --test it stop_replay::`

A test contract for offering one reconsideration before a turn stops. The App is unchanged and no
default changes. All coverage is simulated; no host capability or receiver parity is verified, so
this route stays offline.

- `compose.rs`: one `app-stop-replay/1` sequence over the R-STOP verdict vectors, the H-STOP-REVIEW
  outcomes and the H-STOP-METER export format (`app-stop-meter/1`). The meter writes its export at
  run time, so the replay reads a scripted export in that format.
- `ledger.rs`: offers, lineage and attempts; each physical charge counts once.
- `decide.rs`: skip against one fixed offer under a common deadline.
- `buffer.rs`: drafts stay unseen until everything is rechecked at delivery.
- `effects.rs`: a mock receiver that commits each operation at most once.

## Vectors

`r-stop/` holds three files copied unchanged from `crates/ratio/tests/deliberation/` of Ratio
commit `650021ba` (release 0.10.1 line), with their SHA-256 sums in `r-stop/SHA256SUMS`. A changed
byte fails the test.

The pinned Ratio does not provide the package they describe, so the recorded verdicts are composed,
not recomputed. `input_case_digest` and `assessment_digest` are Ratio's `hash.stable` values and are
not checked here; inputs and verdicts are paired by case ID under the file sums.
