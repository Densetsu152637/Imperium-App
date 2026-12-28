# Red release-train runs, 1 to 28 December

Written by `node scripts/ci/red-runs.mjs --since 2026-12-01 --until 2026-12-28 --markdown`, read on
28 December. A train run is a CI run of a push to `train/**` or of a pull request from `release/*`.
Classes are in [docs/11](../11-ci-cd.md#a-red-release-train). "Yes" is an upper bound: every Windows
leg and every `web-e2e` shard is taken to fail the same way on a maintainer's computer, although
some failures depend on the hosted runner (short `RUNNER~1` paths, administrator rights). "No" has
the reason beside it; "unknown" means the records do not say. The one flake is a job that passed at a
later attempt on the same commit; its log does not name the test. The one log not read belongs to
run 52214018318, which was still in progress (a job tied to Linux, so no figure depends on it).

- Train runs: 74; failed: 48; cancelled with no failed or timed-out job (superseded, not counted): 20.
- Classes: candidate 40, flake 1, infrastructure 5, timed-out or cancelled leg 2.
- Landed trains: 15; train runs per landed train: 4.9.
- Failed runs whose every failing check reproduces on the Windows computer: 13/48 (27%); counting unknown checks as reproducing (upper bound): 14/48 (29%).
- The same with macOS legs left out (runs that had only macOS failures drop): 16/41 (39%); upper bound: 19/41 (46%).
- The same without macOS legs and without taking web-e2e to reproduce: 8/41 (20%).
- Failing tests (counted once per run) that failed on the Windows leg: 59/100 (59%).
- Job logs that could not be read (their failures count as none parsed): 1.

| Day | Run | Branch | Class | Checks (reproduces on Windows: yes, no or unknown, why) |
| --- | --- | --- | --- | --- |
| 2026-12-21 | 50802403794 | train/20261221T123822-1 | candidate | deny: yes (same scripts run on Windows) |
| 2026-12-21 | 50815583418 | train/20261221T135239-1 | candidate | python-cas (macos-latest): no (infrastructure); rust (macos-latest): no (infrastructure); script-worker (macos-latest): no (infrastructure); rust (macos-latest): no (macOS) |
| 2026-12-22 | 50996247839 | release/0.2.545 | candidate | web-e2e: yes (Playwright against a fake daemon runs on Windows) |
| 2026-12-22 | 51011501002 | release/0.2.545 | candidate | web-e2e: yes (Playwright against a fake daemon runs on Windows); rust (windows-latest): yes (Windows leg); rust (ubuntu-22.04): yes (the Windows leg failed the same) |
| 2026-12-22 | 51031015542 | release/0.2.545 | candidate | presence-e2e / presence e2e (linux): no (needs Linux) |
| 2026-12-22 | 51050459772 | release/0.2.545 | candidate | web-e2e: no (timed-out or cancelled leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end) |
| 2026-12-22 | 51060888145 | release/0.2.545 | timed-out or cancelled leg | web-e2e: no (timed-out or cancelled leg) |
| 2026-12-22 | 51116999501 | release/0.2.546 | candidate | web-e2e (4): yes (Playwright against a fake daemon runs on Windows); web-e2e (2): yes (Playwright against a fake daemon runs on Windows); harnesses: unknown (no Windows leg ran it to the end); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); rust (windows-latest): yes (Windows leg) |
| 2026-12-23 | 51231264072 | train/20261223T0110-830 | candidate | web-e2e (1): yes (Playwright against a fake daemon runs on Windows); lint: yes (format, clippy or protocol check); web-e2e (3): yes (Playwright against a fake daemon runs on Windows); presence-e2e / presence e2e (linux): no (needs Linux) |
| 2026-12-23 | 51234193542 | train/20261223T0304-subagent-red | candidate | lint: yes (format, clippy or protocol check); web-e2e (1): yes (Playwright against a fake daemon runs on Windows); presence-e2e / presence e2e (linux): no (needs Linux) |
| 2026-12-23 | 51234300413 | train/20261223T0305-subagent | candidate | lint: yes (format, clippy or protocol check) |
| 2026-12-23 | 51237530287 | train/20261223T0327-subagent-red | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows); web-e2e (1): yes (Playwright against a fake daemon runs on Windows); presence-e2e / presence e2e (linux): no (needs Linux); rust (ubuntu-22.04): yes (the Windows leg failed the same); rust (windows-latest): yes (Windows leg) |
| 2026-12-23 | 51237582372 | train/20261223T0210-830 | candidate | presence-e2e / presence e2e (linux): no (needs Linux); rust (macos-latest): no (timed-out or cancelled leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); rust (windows-latest): yes (Windows leg) |
| 2026-12-23 | 51238267589 | train/20261223T0330-subagent | candidate | python-cas (macos-latest): no (infrastructure); presence-e2e / presence e2e (linux): no (needs Linux); limits (macos-latest): no (infrastructure); rust (windows-latest): yes (Windows leg); script-worker (macos-latest): no (infrastructure); rust (macos-latest): no (infrastructure); rust (ubuntu-22.04): yes (the Windows leg failed the same) |
| 2026-12-23 | 51249665349 | train/20261223T0443-presence | candidate | presence e2e (linux): no (needs Linux) |
| 2026-12-23 | 51252886361 | train/20261223T0443-presence | candidate | presence e2e (linux): no (needs Linux) |
| 2026-12-23 | 51259802173 | train/20261223T0600-presence | candidate | presence e2e (linux): no (needs Linux) |
| 2026-12-23 | 51269680074 | train/20261223T1800-combo | candidate | web-e2e (1): yes (Playwright against a fake daemon runs on Windows); web-e2e (2): yes (Playwright against a fake daemon runs on Windows); web-e2e (3): yes (Playwright against a fake daemon runs on Windows); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (windows-latest): yes (Windows leg); limits (windows-latest): yes (Windows leg); limits (macos-latest): no (infrastructure); limits (ubuntu-22.04): yes (the Windows leg failed the same); script-worker (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg); rust (ubuntu-22.04): yes (the Windows leg failed the same) |
| 2026-12-23 | 51304274194 | release/0.2.547 | candidate | rust (windows-latest): yes (Windows leg) |
| 2026-12-23 | 51316144833 | release/0.2.547 | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows) |
| 2026-12-23 | 51333562286 | release/0.2.548 | candidate | web-e2e (4): yes (Playwright against a fake daemon runs on Windows) |
| 2026-12-23 | 51340061907 | release/0.2.548 | flake | web-e2e (3): no (flake) |
| 2026-12-26 | 51889526801 | train/20261226T031935-1 | infrastructure | python-cas (macos-latest): no (infrastructure); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg) |
| 2026-12-26 | 51898318137 | train/20261226T044301-2 | timed-out or cancelled leg | rust (macos-latest): no (timed-out or cancelled leg) |
| 2026-12-26 | 51907478738 | train/20261226T061109-1 | candidate | lint: yes (format, clippy or protocol check) |
| 2026-12-26 | 51908189461 | train/20261226T061756-2 | candidate | web-e2e (2): yes (Playwright against a fake daemon runs on Windows) |
| 2026-12-26 | 51913303292 | train/20261226T070701-3 | infrastructure | rust (macos-latest): no (timed-out or cancelled leg); limits (macos-latest): no (infrastructure) |
| 2026-12-26 | 51919118390 | train/20261226T080231-1 | candidate | web: yes (same scripts run on Windows) |
| 2026-12-26 | 51919833932 | train/20261226T080921-2 | infrastructure | rust (macos-latest): no (timed-out or cancelled leg); script-worker (macos-latest): no (infrastructure) |
| 2026-12-26 | 51928468163 | train/20261226T092947-01a2b1a | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows); script-worker (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg); limits (macos-latest): no (infrastructure) |
| 2026-12-26 | 51931107370 | train/20261226T095508-01a2b1c | infrastructure | presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg) |
| 2026-12-26 | 51931284465 | train/20261226T0955-h-stop-review-873 | infrastructure | python-cas (macos-latest): no (infrastructure); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg) |
| 2026-12-26 | 51989472086 | train/20261227-cargo-group | candidate | rust (windows-latest): yes (Windows leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); limits (ubuntu-22.04): yes (the Windows leg failed the same); limits (macos-latest): no (infrastructure); limits (windows-latest): yes (Windows leg); rust (macos-latest): no (infrastructure); script-worker (macos-latest): no (infrastructure) |
| 2026-12-26 | 51996464594 | train/20261227-runtime-caps | candidate | web: yes (same scripts run on Windows); python-cas (macos-latest): no (infrastructure); limits (macos-latest): no (infrastructure); rust (macos-latest): no (timed-out or cancelled leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); rust (windows-latest): yes (Windows leg) |
| 2026-12-26 | 52004493069 | train/20261227-cargo-group | candidate | limits (ubuntu-22.04): yes (the Windows leg failed the same); limits (windows-latest): yes (Windows leg) |
| 2026-12-26 | 52006683209 | train/20261227-last-four | candidate | web-e2e (4): yes (Playwright against a fake daemon runs on Windows); web-e2e (2): yes (Playwright against a fake daemon runs on Windows); rust (macos-latest): no (timed-out or cancelled leg) |
| 2026-12-26 | 52015976079 | release/0.2.550 | candidate | web: yes (same scripts run on Windows) |
| 2026-12-27 | 52181198910 | release/0.2.560 | candidate | docs: yes (same scripts run on Windows) |
| 2026-12-27 | 52181984406 | release/0.2.560 | candidate | docs: yes (same scripts run on Windows); lint: no (code built on Unix only); server image (arm64): no (needs Linux); confine (ubuntu-24.04): no (needs Linux); presence-e2e / presence e2e (linux): no (needs Linux) |
| 2026-12-27 | 52185081563 | release/0.2.560 | candidate | lint: yes (format, clippy or protocol check); limits-dbus: no (needs Linux); server image (arm64): no (needs Linux) |
| 2026-12-27 | 52188792350 | release/0.2.560 | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows); server image (arm64): no (needs Linux); server image (amd64): no (needs Linux); presence-e2e / presence e2e (linux): no (needs Linux); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); rust (windows-latest): yes (Windows leg) |
| 2026-12-28 | 52193013551 | train/20261228-release-0.2.560 | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows); server image (amd64): no (needs Linux); presence-e2e / presence e2e (linux): no (needs Linux); limits (windows-latest): yes (Windows leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end); limits (macos-latest): no (infrastructure); rust (windows-latest): yes (Windows leg); limits (ubuntu-22.04): yes (the Windows leg failed the same); rust (macos-latest): no (macOS) |
| 2026-12-28 | 52195945804 | release/0.2.560 | candidate | presence-e2e / presence e2e (linux): no (needs Linux); rust (windows-latest): no (timed-out or cancelled leg); rust (ubuntu-22.04): unknown (no Windows leg ran it to the end) |
| 2026-12-28 | 52197090921 | train/20261228-release-0.2.560-b | candidate | web-e2e (3): yes (Playwright against a fake daemon runs on Windows); presence-e2e / presence e2e (linux): no (needs Linux); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (windows-latest): yes (Windows leg); rust (ubuntu-22.04): unknown (no failure parsed); rust (macos-latest): no (macOS) |
| 2026-12-28 | 52199146250 | train/20261228-release-0.2.560-c | candidate | presence-e2e / presence e2e (linux): no (needs Linux); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure) |
| 2026-12-28 | 52205624925 | train/20261228-release-0.2.560-d | candidate | presence-e2e / presence e2e (linux): no (needs Linux); presence-e2e / presence check on a headless runner (macos-latest): no (infrastructure); rust (windows-latest): no (timed-out or cancelled leg); rust (ubuntu-22.04): unknown (no failure parsed) |
| 2026-12-28 | 52211348150 | release/0.2.560 | candidate | presence-e2e / presence e2e (linux): no (needs Linux) |
| 2026-12-28 | 52214018318 | release/0.2.560 | candidate | presence-e2e / presence e2e (linux): no (needs Linux) |
