# Imperium-App design documents

These documents describe what Imperium will be and how it will be built. They are the
source of truth until code exists; once code lands, each document is updated to describe the
implemented behaviour and to mark anything still aspirational.

| #   | Document                                          | Covers                                                        |
| --- | ------------------------------------------------- | ------------------------------------------------------------- |
| 01  | [Vision and scope](01-vision.md)                  | Goals, non-goals, platforms, principles                       |
| 02  | [Architecture](02-architecture.md)                | Processes, crates, protocol, repository layout, data paths    |
| 03  | [Agent engine](03-agent-engine.md)                | Sessions, the agent loop, reactive delegation, budgets        |
| 04  | [Models and routing](04-models-and-routing.md)    | Endpoints, local runtimes, model discovery, hardware, routing |
| 05  | [Tools and isolation](05-tools-and-isolation.md)  | Tools, MCP, web, code execution, isolation tiers, SSH         |
| 06  | [Extensibility](06-extensibility.md)              | Plugins, skills, hooks, UI mods, telemetry API, permissions   |
| 07  | [Desktop interface](07-desktop-ui.md)             | Layout, scaling, ultrawide, theming                           |
| 08  | [Agent policy](08-agent-policy.md)                | Imperium Doctrine integration and overrides                   |
| 09  | [Media generation](09-media-generation.md)        | Image, video, and audio models                                |
| 10  | [Configuration](10-configuration.md)              | Config layers, schema, secrets                                |
| 11  | [CI/CD and releases](11-ci-cd.md)                 | Checks, release channels, bundles, runtime packs              |
| 13  | [Decisions](13-decisions.md)                      | Decision log and open questions                               |
| 14  | [Projects and automation](14-projects-and-automation.md) | Projects, project agents, schedules                    |
| 15  | [Mobile and remote](15-mobile-and-remote.md)      | Phone app, pairing, connectivity                              |
| 16  | [Pets](16-pets.md)                                | Pixel companions driven by agent state                        |
| 17  | [Memory](17-memory.md)                            | Global and environment memory: storage, recall, writing, privacy  |
| 18  | [Workflow contract](18-workflow-contract.md)      | Public contract for custom workflows; context retrieval (RAG) |
| 20  | [Claude harness](20-claude-harness.md)            | `imperium mcp-serve`: Claude Code drives sessions and tests agents |
| 21  | [Knowledge agents](21-knowledge-agents.md)        | Subagents that keep loaded context and answer other agents' questions (stage 1 implemented) |
| 22  | [UI design principles](22-ui-design-principles.md) | The rules every interface follows: tiers, tokens, states, accessibility, copy; the UI feature checklist and reviewer checks |
| 23  | [Cloud API client](23-cloud-api-client.md) | The public wire crate `imperium-cloud-client`, where the private contract lives, and how the two stay in step |
| 24  | [Running on a server](24-server.md)               | Self-hosting guide: the server image and stack, secrets, connecting over SSH or pinned TLS, updates |
| 24  | [Wire snapshots and replay](24-wire-snapshot.md) | How a project leaves this computer as scanned git objects, and how returned commits come back |

## Conventions

- **Must / should / may** carry their usual RFC 2119 meaning.
- Performance and cost figures are estimates until measured.
- A change to a contract (protocol, config schema, mod API) updates the owning document in the
  same pull request.
