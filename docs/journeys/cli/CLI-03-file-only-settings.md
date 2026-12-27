# CLI-03: Settings that only the config file (or a dedicated screen or CLI command) edits (light pass)

Persona: advanced user maintaining `config.toml` by hand.
Goal: change the settings that `imperium config set` and the Settings rows do not offer, and confirm the daemon reports and honours them.
Entry state: scratch `IMPERIUM_HOME`; the user config path from Settings -> Data and changes "Config file" (or `imperium config explain daemon.port`).
Preconditions: a text editor; the daemon can be restarted (Settings -> Daemon, SHL-07).
Replaces: none.

Steps
| # | Intent | Action | Expected visible result |
| 1 | Find the file | Settings -> Data and changes | Row "Config file" shows the path of the user config file |
| 2 | Edit a key | Add `[initiative]` `review_every_min = 120` to the file, restart the daemon | `imperium config explain initiative.review_every_min` shows the user file as the source and 120 |
| 3 | Invalid file | Put `[daemon]` `port = "x"`, restart | The daemon refuses the file with a message naming it and the key; the app shows the not-connected banner or an error notice; fix the file and Start again |
| 4 | Not in the registry | `imperium config set initiative.poll_s 30` | Refused: only the keys listed in the Settings window are settable this way |
| 5 | See the effect | Use the matching screen from the table below | The behaviour changes (or the screen is read-only) as listed |
| 6 | Project files | Put narrowing keys in `<project>/.imperium/config.toml` | Environment -> "Configuration file" (ENV-03) lists them as Applied or Refused |

Settings that are not Settings-window rows (every key not in the registry table), with the screen or command that edits them and the journey that exercises that path:

| Keys | How they are edited | Journey |
| --- | --- | --- |
| `budgets.week_start`, `budgets.month_start_day`, `budgets.thresholds`, `budgets.limits[]` (id, name, scope, target, window, tokens, cost_usd, action, thresholds) | Settings -> Permissions and budgets | POL-03 |
| `permissions.grants[]`, `permissions.rules[]` (tool, pattern, action) | Settings -> Permissions and the environment's Permissions | POL-01, ENV-04 |
| `permissions.allow`, `permissions.ask`, `permissions.deny`, `permissions.additional_directories`, `permissions.needs_review` | file only; read and reported by `imperium permissions migrate --dry-run` | this journey |
| `permissions.auto.hard_deny`, `.soft_deny`, `.allow`, `.environment` | file only; the built-in lists are printed by `imperium auto-mode defaults`, the ones in force by `imperium auto-mode config` | this journey; POL-02 |
| `mcp.servers.<name>.*` | Connectors | EXT-01 |
| `plugins.marketplaces.<name>.*` | Plugins -> Marketplaces | EXT-02 |
| `endpoints.<id>.base_url`, `.api_key`, `.pricing."<model>"`, `.kind` | "Connect an API endpoint" writes base_url and api_key; pricing is edited per model row (Input/Output price); kind is file-only | MOD-05, MOD-04 |
| `models.catalog[]`, `models.overrides.<id>.*` (alias, card, enabled, tier, tags, context_window, input_usd_per_mtok, output_usd_per_mtok), `models.disabled`, `models.hidden` | Model configuration dialog and the Models panel marks | MOD-04, MOD-05, MOD-02 |
| `models.suggestions[]` | file only | this journey |
| `runtime.llamacpp.models."<id>".*` (context, pool_tokens, slots, cache_type_k, cache_type_v, flash_attn, max_gpu_layers, cpu_moe_layers, moe_context_policy, draft_model, draft_max, draft_min, draft_gpu_layers, max_wait_s, max_output_tokens, extra_args) | Model configuration dialog (saved to `models.toml`); `moe_context_policy` has no control (gap G-1) | MOD-04 |
| `runtime.llamacpp.slots`, `.pool_tokens`, `.flash_attn`, `.max_output_tokens`, `.cache_ram_mb`, `.swap_cache_mb`, `.min_residency_s`, `.max_swaps_per_min`, `.swap_gain`, `.max_wait_s` (global defaults) | file only | this journey |
| `routing.rules[]`, `routing.builtin_rules` | file only | this journey |
| `knowledge.slot_cache_share` | file only | this journey |
| `harness.script_calls`, `harness.script_suspensions`, `harness.script_approval_wait_secs`, `harness.script_exec_secs`, `harness.script_wall_secs`, `harness.script_memory_mb`, `harness.script_workers`, `harness.script_output_chars`, `harness.script_code_chars`, `harness.offered`, `harness.settings."<package>".<key>` | file only | this journey |
| `ratio.trust`, `ratio.limits`, `ratio.secret_paths`, `ratio.secret_commands`, `ratio.secrets`, `ratio.log_level`, `ratio.authored` (off until `enabled = true`; then the root agent has `write_harness` and `run_harness`, a hosted model needs `provider_tools = false` on its `models.catalog` row or endpoint, and a harness that wants the agent's own tools asks you first), `ratio.live_view_rate`, `ratio.trusted_projects` | file only (your own config; `config.set` answers only the user's process) | this journey |
| `initiative.review_every_min`, `.idle_min`, `.digest_every_hours`, `.max_suggestions`, `.max_sessions_per_day`, `.max_concurrent`, `.poll_s`, `.review_timeout_s`, `.read_forge`, `.forge_max_items` | file only; each agent's own mode is in the agent form | this journey, ENV-04 |
| `load.sample_s`, `.settle_s`, `.busy_cpu_pct`, `.saturated_cpu_pct`, `.busy_free_ram_mb`, `.saturated_free_ram_mb`, `.saturated_swaps_per_min`, `.interactive_hold_min` | file only | this journey |
| `secrets.store`, `secrets.directory`, `github.token_source`, `github.watch[]` | file or environment only (never `config.set`) | this journey |
| `remote.tls.listen`, `.allow_non_loopback`, `.token_secret`, `.cert_secret`, `.key_secret` | file only | this journey |
| `projects[]`, `schedules[]`, `hooks[]` | file; `imperium project`, `imperium schedule` | this journey |
| `media.speech`, `media.transcription`, `media.image` (structured form) | file; image keys also in SET-11 | this journey, SET-11 |
| `daemon.socket_dir` | file only (Unix) | this journey |
| `sessions.worktree_dir` (deprecated) | hidden in the app; migrated by the Worktrees pane notice | WT-01 |

Success criteria

- Each row above was read from the file, shown by `config explain`, and the matching screen (or its absence) recorded; no key silently ignored (a daemon that ignores a key must say so in its log).

Edge and error branches
| Step | Condition | Expected result and recovery |
| 2 | Typo in a key name | The daemon reports unknown keys (record whether it does; suspected S-15 if silent) |
| 3 | A layer that is not allowed to set the key (project file) | Refused with a notice naming the key |
| 5 | The key is user-only and an agent edits the file | Daemon started by an agent ignores `IMPERIUM_*` env for those keys |

Accessibility per step
| Step | Keyboard only | Screen reader announcement | Contrast | Focus |
| all | Terminal and editor work; the app parts follow their own journeys | n/a | n/a | n/a |

Variants

- Windows and POSIX paths; line endings; a config file with comments (they are kept by `config set`).

What changed

- 2026-12-20 UX-JOURNEYS/map-1: journey created; not yet walked. Light coverage by design.
- 2026-12-20 UX-REWORK/settings-1: the Data and storage row is now "Config file".
- 2026-12-22 CLOSE-1: `harness.code_mode` left the file-only list (it has a row in SET-02). Not walked.
