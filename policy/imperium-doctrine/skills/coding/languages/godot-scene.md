# Godot scene contracts

Role: shared. Lane: core. Load when: implementing or reviewing typed GDScript scene boundaries, signal connections, or per-instance Resource state.

Use these checks for typed GDScript scene changes and reviews. Confirm the project's supported Godot version from its project configuration and CI, then record `Engine.get_version_info()` in the configured [Godot fixture](../patterns/README.md#godot). The APIs below are for Godot 4. Use the project's corresponding APIs on other versions. A report from an unsupported build leaves target behavior unverified.

1. Identify the scene that creates the node, the node that owns its behavior, and the dependencies required when the scene starts. Prefer a typed exported node reference for a dependency assigned in the scene. For an optional path, use `get_node_or_null()` and handle an absent or wrong-type node at the boundary. Check inherited scenes and overrides in the editor's scene tree and Inspector. Replace the expected dependency with a missing or wrong-type node in the fixture. Expect initialization to reject a broken required dependency before wiring signals.
2. Declare typed signal payloads and matching callback parameters. Record the emitter, receiver, callback, and who owns the connection. For a tree-scoped subscription to an emitter that outlives the scene, connect once when the scene is active and disconnect the same callable on exit. Check `is_connected()` against that callable, including any bound arguments. A re-entering node needs an attach path that runs again. Inspect scene-authored connections as well as script connections to detect two routes to the same callback.
3. After an `await`, check `is_instance_valid()` before using a saved node reference. For a tree-scoped action, then check `is_queued_for_deletion()` and `is_inside_tree()`. Compare the attachment generation captured before the wait with the current one so an old completion cannot write into a new attachment of the same node. Delay a completion in the fixture, detach or free the target, and release the wait. Repeat after reattaching the same instance. Expect zero stale writes in each case. If a late write occurs, inspect the first state or node access after the wait.
4. Treat shared `Resource` defaults as read-only. Keep mutable state on the owning node or give each scene instance its own resource. Use `resource_local_to_scene` when the project relies on per-instance duplication at scene instantiation. Inspect nested resources as well, since duplicating the outer object alone can leave a shared reference. Instantiate the scene twice, change one instance, and assert the second keeps the default. If both values change, compare the resource and subresource identities in the two instances.

## Example Godot scene fixture

In a Godot 4 project fixture, a long-lived `Bell` emits `rung(cooldown_ticks: int)` to a typed `Listener` in the `Gate` scene. The listener applies the payload after a controlled wait. Count active connections from Bell to that listener across equivalent callables, callback deliveries, and writes for the event being tested. On initial entry and re-entry, complete one current event. After detachment, emit once. For the stale case, release only the pre-detachment wait after the same listener has re-entered. Two separately bound forwarding callables simulate duplicate delivery. A callback still reached after detachment exposes a missed disconnect even when the continuation guard prevents a write.

| Event | Connections | Deliveries for event | Writes for event |
| ----- | ----------- | -------------------- | ---------------- |
| Initial attachment | 1 | 1 | 1 |
| Detachment | 0 | 0 | 0 |
| Reattachment | 1 | 1 | 1 |
| Stale completion | 1 | 0 | 0 |
| Duplicate connection | 2 | 2 | 2 |
| Missed disconnect | 1 | 1 | 0 |

For the resource check, instantiate A and B with cooldown 3 and set A to 7. Use a deliberately shared, mutable resource as the negative control.

| Resource arrangement | A after write | B after write |
| -------------------- | ------------- | ------------- |
| Scene-local cooldown | 7 | 3 |
| Shared mutable cooldown | 7 | 7 |

These expected traces are fixtures for review. Record runtime behavior only from an observed check on the supported engine and scene revision.
