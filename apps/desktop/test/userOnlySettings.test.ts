// Which settings go through the app's own connection (src/settings/userOnlySettings.ts). Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { serverRefusesSetting, userOnlySetting } from "../src/settings/userOnlySettings.ts";

test("every setting is the user's own unless it is named as one an agent may set", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "terminal.shell", "terminal", "runtime.llamacpp.custom_path", "mcp.trusted_projects", "permissions.mode", "isolation.tier", "extensions.plugin_dirs", "web", "web.search", "web.local.engines", "web.allow_domains", "github.autofix.push", "limits.mode", "limits.commands.memory_mb", "hardware.ram_mb", "hooks", "mcp.servers", "browser.cookies", "models.local.enabled", "daemon.port", "harness.select", "voice.local.binary", "github.session_gh", "workspaces.root", "sessions.worktree_dir", "models.default", "models.folders", "agents.max_steps", "github.autofix.enabled", "workflow.enforce", "memory.write.global", "resume.mode", "something.new", "Pets.fidget", "pets.fidget ", "pets", ""]) {
    assert.equal(userOnlySetting(key), true, key);
  }
  for (const key of ["pets.fidget", "pets.pet", "models.effort", "policy.personality", "voice.local.model", "github.automerge.default_method", "context.auto_compact_at"]) {
    assert.equal(userOnlySetting(key), false, key);
  }
});

test("a server refuses the access, terminal, trusted project and runtime program settings, and takes the rest", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "terminal", "terminal.shell", "mcp.trusted_projects", "runtime", "runtime.cursus", `runtime.${"n" + "cm"}`, "runtime.llamacpp.custom_path", "runtime.llamacpp.update_external", "runtime.llamacpp.models.m.extra_args", "runtime.vllm.command", "runtime.vllm.docker_image", "Runtime.LlamaCpp"]) {
    assert.equal(serverRefusesSetting(key), true, key);
  }
  for (const key of ["phones.other", "permissions.mode", "limits.mode", "web.search", "harness.select", "workspaces.root", "models.folders", "mcp.servers", "runtime.llamacpp.context", "runtime.vllm.max_gpu_memory_utilization", "policy.personality"]) {
    assert.equal(serverRefusesSetting(key), false, key);
  }
});

test("the runtime program parts a server refuses are the daemon's", () => {
  const rust = readFileSync(new URL("../../../crates/imperium-policy/src/permissions.rs", import.meta.url), "utf8");
  const listed = /fn runtime_binary_key[\s\S]*?RISKY: &\[&str\] = &\[([\s\S]*?)\];/.exec(rust)?.[1] ?? "";
  const parts = [...listed.matchAll(/"([^"]+)"/g)].map((match) => match[1]);
  assert.ok(parts.length > 0, "the list moved: update this test");
  for (const part of parts) assert.equal(serverRefusesSetting(`runtime.llamacpp.${part}`), true, part);
  const access = readFileSync(new URL("../../../crates/imperium-core/src/rpc/access.rs", import.meta.url), "utf8");
  const groups = [...(/ACCESS_SETTINGS: &\[&str\] = &\[(.*?)\];/.exec(access)?.[1] ?? "").matchAll(/"([^"]+)"/g)].map((match) => match[1]);
  assert.ok(groups.length > 0, "the list moved: update this test");
  for (const group of groups) assert.equal(serverRefusesSetting(`${group}.example`), true, group);
});
