---
name: environment-configuration
description: "Use when changing config, env files or secrets: wiring, config output, secret handling."
---

# Environment configuration and secrets

Role: shared. Lane: core. Load when: changing configuration, environment files or secrets, or inspecting hook configuration.

This guide owns environment wiring, sensitive configuration output, and secret handling. Load Compose discovery and project identity (skill `doctrine:containers`) before inspecting or changing container configuration.

## Inspect hook declarations

On request, inspect the named host, scope and installed pack revision. Root reviews the result and routes changes to the owner. A leaf returns read-only evidence within its brief. An inspection gives no authority to change registration or trust.

1. Use the [host registry and adapter](../../hosts/README.md#adapter-documents) to find the manifest. Claude Code and Codex packages use `hooks/hooks.json`. Antigravity's `hooks.example.json` is a workspace template. If the registry declares no native hooks, or the host or event has no adapter mapping, report `unsupported` for that native capability and stop its inspection.
2. Record declared ID, event, exact matcher, handler, arguments, purpose, data effects and opt-in. Without an ID, use the event, matcher, handler and arguments as the locator. If supplemental metadata is present, compare those fields with the installed declaration. Discard a stale description and name the changed fields. Use the handler documentation for its effects and mark undocumented effects unknown.
3. Record `observed enabled` or `observed disabled` only when authorized read-only host state identifies that entry in the named scope. For example, a trusted entry shown by the Codex hook panel for this workspace is host evidence. If the entry is missing or the evidence is only a package or template, record `unknown`. Evidence of invocation must identify the hook, event and scope.

### Launcher and event matching

Check interpreter and script separately against the host's declared arguments and available resolution evidence. A wrapper path alone leaves the interpreter unknown. Claude Code passes the script as a Node argument. Codex uses `node -e` and resolves it under `PLUGIN_ROOT`. Antigravity's template needs an absolute pack path. Report a conflicting launcher path or unresolved target as unverified. Use read-only evidence and leave launch to the host. In the Codex git guard declaration, `Bash` matches `PreToolUse` and `PowerShell` misses. Antigravity declares `run_command` instead. Trace apparent duplicates to the exact group and arguments before attributing repeated invocations. Two Claude Code startup entries for the same script but different part arguments are distinct. If a retained trace shows a timeout or unfinished observer, record the event and last outcome and return it to the hook owner for lifecycle diagnosis.

### Rule proposals and timing

Route a requested policy proposal through [capture-rule](../../workflows/capture-rule.js) and consult the [owner override procedure](../../guides/owner-overrides.md) for existing controls. Show the host, scope, event, matcher, outcomes for a match and a near miss, and the effects. Keep the draft disabled until explicit owner approval covers content and activation. One authorization can cover both. Read back any authorized change against that same declaration.

For [profiling](../operations/performance.md#profiling), repeat a fixed synthetic corpus of matching, nonmatching and applicable lifecycle events on both revisions. Record OS, Node version, repeats, median and tail percentile with spread. Alternate revisions under the same conditions and separate startup and handler time if measurable. Changed outcomes, missing trials or incomparable environments leave the timing claim unverified.

## Environment wiring

- Discover required variables from the project's documentation and files; do not invent variable names or create runtime configuration as generic setup.
- Compose shell variables and `.env`/`--env-file` values can interpolate the model but do not automatically enter a container: the service must wire them through `environment`, `env_file`, or another mechanism. Service-level `env_file` and CLI `--env-file` have different roles; inspect the project's intended wiring before changing either.

## Configuration output

`docker compose config` may contain resolved credentials. Treat interpolated output as sensitive; keep sensitive values out of logs, chat, and committed files.

## Secret handling

- Keep credentials out of source control, command examples, shell history, logs, and generated artifacts. Use the project's supported local secret mechanism, ignored env file, or managed secret store. Verify ignore rules before creating a local credentials file; never replace a user-owned secret file.
- Commit only sanitized placeholder examples when the project expects them.
- Compose secrets are mounted files distinct from environment variables; do not assume they have the protection of an external production secret manager.

References: [Compose environment variables](https://docs.docker.com/compose/how-tos/environment-variables/), [interpolation](https://docs.docker.com/compose/how-tos/environment-variables/variable-interpolation/), [Compose secrets](https://docs.docker.com/compose/how-tos/use-secrets/), [Docker Engine secrets](https://docs.docker.com/engine/swarm/secrets/).
