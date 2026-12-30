# Model reason check

Role: shared. Lane: claude. Load when: changing the check, or its refusal is unclear.

`model-reason.mjs` enforces the burden of proof of model and effort (skill `doctrine:dispatch`) on root's `Agent` and `Task` calls, inside the `pursue-policy.mjs` process and before any writer reservation. Each refusal names everything missing in one message; the call passes once corrected.

- A call names a `model` when its agent would otherwise run on root's: Doctrine's own agents and the host's general ones (no type, `general-purpose`, `claude`, `Explore`, `Plan`). `fork` needs none, `inherit` counts as none, and any other type may pin its model, so it passes without one with a note. A named model is judged the same for every type.
- The tier comes from `tiers` in `hosts/claude-code/host.json` (`map`, plus `also`). Economy needs no reason. A model the file does not list passes with a note.
- Above Economy the `prompt` holds a line that starts with `Model reason:` (a list, number, heading or quote mark and bold are allowed), with text that does not start with `<`.
- At Frontier that line contains a trigger: security boundary, public interface, concurrency, persistence, migration, irreversible, invention, lower-tier attempt failed, or `owner order` (the user asked for this model).
- `Workflow`: `agent()` calls never reach a hook. An inline `script` with more literal `model:` values above Economy than `Model reason:` marks gets a one-line reminder and is never refused. Models set through a variable, `scriptPath` and named workflows are not seen.
- `SendMessage` and Imperium sessions are not checked.

It judges that a reason of the right form is there, never that it is true: "no security boundary here" passes at Frontier. It guards cost, not safety, so if it fails the dispatch goes through with one warning. Plugin option `modelCheck` (default on) or `DOCTRINE_MODEL_CHECK=off` turns it off. Claude Code only; other hosts have the written rule.
