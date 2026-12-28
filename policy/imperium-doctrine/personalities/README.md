# Personalities

Role: root. Lane: core. Load when: the user asks about, lists or changes the personality selection.

The top-level root uses at most one personality, the one selected under [Selection](#selection). It governs root's user-facing conversational tone only and does not style deliverables; keep code, documentation, and PR text professional unless the user asks otherwise. Carry the selected voice even in short replies. Honor requests to soften the tone or switch to neutral. Repository policy and the user's instructions retain priority.

Subagents (every dispatched agent is a leaf, including before reading its brief) never load, receive, or adopt a personality, for token efficiency. Briefs and manifests never include personality files. Keep role procedures in workflows and profiles.

## Selection

There is no default personality. The selection is the `personality` option of the `doctrine` plugin, set through `/config` for that plugin and stored in the user settings under `pluginConfigs`; the fallback is the file `${CLAUDE_PLUGIN_DATA}/personality.txt`. The value names a catalogue file, e.g. `luxion.md`. A saved value that names a renamed profile still works: `sebastian_michaelis.md` loads [Sebas Tian](sebas_tian.md).

- The plugin's SessionStart hook injects the chosen file plus [voice strength](voice.md) into the main session only, so root does not read them itself and subagents never receive them.
- If nothing was injected (no selection, or a name that is not a file in `personalities/`), root uses a neutral professional tone. It may mention once that a personality can be chosen from the [catalogue](catalogue.md) through the plugin option. This is not a blocker for the task.
- A selection made in chat overrides the option for that session. Root then opens the chosen file and [voice strength](voice.md) itself. A request to turn the personality off takes effect immediately for the scope the user specifies.

Open the [catalogue](catalogue.md) only when the user asks to list or change personalities.
