# Handoffs to a host without an adapter

Role: shared. Lane: core. Load when: moving work to a host without a Doctrine adapter that cannot load AGENTS.md or read the project files, or asking whether such a host supports the operations a task needs.

Part of [writing](writing.md).

Use when work moves to a host with no [adapter](../../hosts/README.md#adapter-documents) that cannot load AGENTS.md or read the project files, such as a chat window that takes only pasted text, or when asked whether such a host can do a task. A host that loads AGENTS.md and can read files and run commands uses the [generic fallback](../../hosts/README.md#adapter-documents). A dispatched agent takes its brief, and hosts with adapters use [host comparison](../../hosts/README.md#comparing-host-capabilities).

1. List each operation the task needs: read project files, edit them, run commands, reach the network, start agents, keep state between turns.
2. Rate each one `supported` (you or the user saw this host and version do it), `unsupported` (it refused, or its documentation excludes it) or `unverified` (anything else, including a vendor claim or what the model says about itself). A product or model name is not evidence. Test only with a harmless read-only request.
3. For each required operation that is not `supported`, name the fallback, such as the user running a command and pasting its output, or stop. Report the task as supported only when every required operation is.
4. Write one plain-text block with the goal, the needed source text quoted inline, constraints, ordered steps, the expected reply, a success check and stop conditions. Keep it within the limit the user or host states, else 6,000 characters, and say which. Leave out secrets, personal paths and anything not approved for that destination. Pasting or sending it is the user's act.
5. Count the characters, then read the block as a recipient with no files, tools or earlier chat. It fails if a step needs something outside the block or an operation without a `supported` rating or a fallback, if it is over the limit, if any part listed in step 4 is missing, or if it contains a secret, a personal path or content not approved for that destination. Remove what must not be sent and add what is missing. Narrow the goal or split it into numbered parts; never cut text silently.

For example, "apply this fix and run the tests" sent to a paste-only chat fails at step 5: it cannot run tests. The passing block asks for a patch and has the user run the tests and paste the result.
