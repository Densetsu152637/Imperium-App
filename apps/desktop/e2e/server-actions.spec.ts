// What a window connected to a server offers besides its sessions (#886): each action the server takes
// goes over the native relay, and each one it refuses to every connection (imperium-core
// `user_only`) is left out with its reason. The refusals themselves are tested in the daemon.
import type { EnvironmentAgent, LocalSearchStatusResult, McpServerInfo } from "@imperium/protocol";
import type { Page } from "@playwright/test";

import { CATALOG_SERVER, fakeConnectors, fakeLocalModels } from "./fake-data.ts";
import { fakeEnvironment, type FakeDaemon } from "./fake-daemon.ts";
import { expect, test, type NativeCommands } from "./fixtures.ts";
import { choose, openApp, panel } from "./journeys/journey.ts";
import { openServers, pretendServer, relayed, switchFromAnotherWindow } from "./server-window.ts";

/** Opens the app connected to a server that answers from `daemon`. */
async function openOnServer(page: Page, daemon: FakeDaemon, native: NativeCommands) {
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [] }));
  await openApp(page);
  await switchFromAnotherWindow(page);
}

/** The server got every call of `methods` over the relay, and none by the app's local connection. */
function expectOnlyRelayed(daemon: FakeDaemon, native: NativeCommands, methods: string[]) {
  for (const method of methods) expect(daemon.called(method), method).toEqual(relayed(native, method));
}

const PLANNER: EnvironmentAgent = {
  id: "agent-1",
  name: "Planner",
  role: "Keep the roadmap current",
  session_id: "s-agent",
  initiative: "suggest",
  permissions: { mcp: "all", mcp_servers: [], plugins: "all", plugin_names: [], local_files_only: false },
};

test("an environment is created on a server with a typed folder, and changed there", async ({ page, daemon, native }) => {
  daemon.on("environments.update", (params) => ({ ...daemon.environments[0], ...(params as object) }));
  await openOnServer(page, daemon, native);
  const projects = panel(page, "Projects");
  await projects.getByRole("button", { name: "New environment" }).click();
  const created = page.getByRole("dialog", { name: "New environment" });
  await created.getByRole("textbox", { name: "Name" }).fill("Atlas");
  await created.getByRole("button", { name: "Folders & runtime" }).click();
  // The system's folder picker shows this computer's folders, not the server's.
  await expect(created.getByRole("button", { name: "Add folder" })).toHaveCount(0);
  await created.getByRole("textbox", { name: "Folder path" }).fill("/srv/atlas");
  await created.getByRole("button", { name: "Add path" }).first().click();
  await expect(created.getByRole("list", { name: "Folders" })).toContainText("/srv/atlas");
  await created.getByRole("button", { name: "Create", exact: true }).click();
  await expect(created).toHaveCount(0);
  expect(relayed(native, "environments.create")).toEqual([expect.objectContaining({ name: "Atlas", folders: ["/srv/atlas"] })]);

  await projects.getByRole("button", { name: "More for demo", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  const edited = page.getByRole("dialog").filter({ has: page.getByRole("textbox", { name: "Name" }) });
  await edited.getByRole("textbox", { name: "Name" }).fill("demo two");
  await edited.getByRole("button", { name: "Save", exact: true }).click();
  await expect.poll(() => relayed(native, "environments.update")).toEqual([expect.objectContaining({ id: "env-demo", name: "demo two" })]);
  expectOnlyRelayed(daemon, native, ["environments.create", "environments.update"]);
});

test("a server's persistent agents are added, changed and started from their suggestions", async ({ page, daemon, native }) => {
  daemon.environments = [{ ...fakeEnvironment("env-demo", "demo", "/work/demo"), agents: [PLANNER] }];
  daemon.on("environments.agent_create", (params) => ({ ...PLANNER, ...(params as object), id: "agent-2", started: true }));
  daemon.on("environments.agent_update", (params) => ({ ...PLANNER, ...(params as object), started: true }));
  daemon.on("initiative.get", () => ({
    environment_id: "env-demo", agent_id: "agent-1", mode: "suggest", reviewing: false, waiting: null, last_review_at: null,
    next_review_at: null, last_error: null, digest: null, started_today: 0, max_per_day: 3, running: 0, max_concurrent: 1,
    suggestions: [{ id: "w1", title: "Fix the flaky test", prompt: "Fix it", reason: "It failed twice", source: "CI", created_at: 1_700_000_000_000, status: "open" }],
  }));
  daemon.on("initiative.start", () => ({ session_id: "s1" }));
  await openOnServer(page, daemon, native);
  await panel(page, "Projects").getByRole("button", { name: "More for demo", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  const dialog = page.getByRole("dialog").filter({ has: page.getByRole("button", { name: "Folders & runtime" }) });
  await dialog.getByRole("button", { name: "Agents", exact: true }).click();

  await dialog.getByRole("button", { name: "Add agent" }).click();
  await dialog.getByRole("textbox", { name: "Name" }).filter({ visible: true }).fill("Reviewer");
  await dialog.getByRole("button", { name: "Add", exact: true }).click();
  await expect.poll(() => relayed(native, "environments.agent_create")).toEqual([expect.objectContaining({ environment_id: "env-demo", name: "Reviewer" })]);

  await dialog.getByRole("button", { name: "Edit Planner" }).click();
  const role = dialog.getByRole("textbox", { name: "Role" });
  await role.fill("Review open designs");
  await dialog.getByRole("button", { name: "Save agent" }).click();
  await expect.poll(() => relayed(native, "environments.agent_update")).toEqual([expect.objectContaining({ agent_id: "agent-1", role: "Review open designs" })]);

  await dialog.getByRole("button", { name: "Edit Planner" }).click();
  await choose(page, dialog, "Initiative", /^Off/);
  expect(relayed(native, "environments.agent_update")).toHaveLength(1);
  const asked = page.getByRole("alertdialog", { name: "Discard changes?" });
  for (const leave of ["Back to agents", "Cancel"]) {
    await dialog.getByRole("button", { name: leave, exact: true }).filter({ visible: true }).first().click();
    await asked.getByRole("button", { name: "Keep editing" }).click();
  }
  await dialog.getByRole("button", { name: "Save agent" }).click();
  await expect.poll(() => relayed(native, "environments.agent_update")).toHaveLength(2);
  expect(relayed(native, "environments.agent_update")[1]).toEqual(expect.objectContaining({ agent_id: "agent-1", initiative: "off" }));
  await dialog.getByRole("button", { name: "Edit Planner" }).click();
  const initiative = dialog.getByRole("region", { name: "Initiative of Planner" });
  const start = initiative.getByRole("list", { name: "Suggestions from Planner" }).getByRole("button", { name: "Start" });
  await role.fill("Half-typed");
  await start.click();
  await asked.getByRole("button", { name: "Keep editing" }).click();
  expect(relayed(native, "initiative.start")).toEqual([]);
  await start.click();
  await asked.getByRole("button", { name: "Discard changes" }).click();
  await expect.poll(() => relayed(native, "initiative.start")).toEqual([{ environment_id: "env-demo", agent_id: "agent-1", suggestion_id: "w1" }]);
  expectOnlyRelayed(daemon, native, ["environments.agent_create", "environments.agent_update", "initiative.start"]);
});

test("a change an agent made to a server's config is undone there", async ({ page, daemon, native }) => {
  const change = {
    id: 4, at_unix_ms: 1_700_000_000_000, session_id: "s1", kind: "model_card", summary: "Wrote the card of tiny",
    model: "tiny", model_kind: "local", before: null, after: "Small and fast", undone_at_unix_ms: null,
  };
  daemon.on("config.changes", () => ({ changes: [change] }));
  daemon.on("config.undo", () => ({ change, message: "The card of tiny is as it was." }));
  await openOnServer(page, daemon, native);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Changes by agents" }).click();
  await settings.getByRole("button", { name: "Undo" }).click();
  await expect(settings.getByText("The card of tiny is as it was.")).toBeVisible();
  expect(relayed(native, "config.undo")).toEqual([{ id: 4 }]);
  expectOnlyRelayed(daemon, native, ["config.undo"]);
});

test("a server's local models are switched on there, while its runtime and folder picker are not offered", async ({ page, daemon, native }) => {
  fakeLocalModels(daemon);
  daemon.on("models.add_endpoint", () => ({ id: "lab", default: null }));
  await openOnServer(page, daemon, native);
  await page.getByRole("banner").getByRole("button", { name: "Local models" }).click();
  const dialog = page.getByRole("dialog").filter({ has: page.getByRole("switch", { name: "Enabled: local models" }) });
  await dialog.getByRole("switch", { name: "Enabled: local models" }).click();
  await expect.poll(() => relayed(native, "config.set")).toEqual([{ key: "models.local.enabled", value: true }]);

  const runtime = dialog.getByRole("region", { name: "llama.cpp runtime" });
  await expect(runtime.getByText("Not available on a server")).toBeVisible();
  await expect(runtime.getByRole("button")).toHaveText(["Check"]);
  const folder = dialog.getByRole("group", { name: "Add a model folder" });
  await expect(folder.getByRole("button", { name: "Add folder" })).toBeDisabled();
  await expect(folder).toContainText("The folder picker shows this computer.");

  await dialog.getByRole("group", { name: "Connect an API endpoint" }).getByRole("button", { name: "Connect" }).click();
  const form = dialog.getByRole("form", { name: "Connect an API endpoint" });
  await expect(form.getByLabel("API key")).toHaveCount(0);
  await form.getByLabel("Name").fill("lab");
  await form.getByLabel("Base URL").fill("http://lab.test/v1");
  await form.getByRole("button", { name: "Connect" }).click();
  await expect.poll(() => relayed(native, "models.add_endpoint")).toEqual([expect.objectContaining({ id: "lab", api_key: null })]);
  expectOnlyRelayed(daemon, native, ["config.set", "models.add_endpoint"]);
});

test("a server's connectors and agent files are shown and not changed, with the reason", async ({ page, daemon, native }) => {
  const notes: McpServerInfo = {
    name: "notes",
    config: {
      command: "notes-server", args: [], env: {}, secret_env: {}, url: null, headers: {}, bearer_secret: null, allow: [], enabled: true,
      timeout_s: null, catalog: null,
    },
    status: { state: "connected", tools: ["search"], error: null, checked_at: null, missing_secrets: [], sign_in: null },
  };
  fakeConnectors(daemon).servers.push(notes);
  daemon.on("agent_files.list", () => ({
    files: [{
      scope: "user", folder: "agents", file: "critic.md", path: "/config/agents/critic.md", text: "", name: "critic",
      description: "Reviews designs", tools: null, model: null, problem: null, ignored_keys: [], loaded: true, editable: true,
    }],
    user_dir: "/config/agents", project_dir: null, project_trusted: false, problems: [],
  }));
  await openOnServer(page, daemon, native);
  await page.getByRole("banner").getByRole("button", { name: "Connectors" }).click();
  const dialog = page.getByRole("dialog", { name: "Connectors" });
  const reason = dialog.getByText("Not available on a server");
  await expect(dialog.getByText("notes", { exact: true })).toBeVisible();
  await expect(reason).toBeVisible();
  await expect(dialog.getByRole("switch", { name: "notes enabled" })).toBeDisabled();
  await expect(dialog.getByRole("button", { name: "More for notes" })).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Add custom" })).toHaveCount(0);

  await dialog.getByRole("tab", { name: "Browse" }).click();
  await expect(dialog.getByRole("heading", { name: CATALOG_SERVER.name })).toBeVisible();
  await expect(reason).toBeVisible();
  await expect(dialog.getByRole("button", { name: /^Add/ })).toHaveCount(0);

  await dialog.getByRole("tab", { name: "Agents" }).click();
  await expect(dialog.getByText("Reviews designs")).toBeVisible();
  await expect(reason).toBeVisible();
  await expect(dialog.getByRole("button", { name: /New agent|Edit|More for critic/ })).toHaveCount(0);
});

test("a server's worktrees and local search say why nothing can be done with them", async ({ page, daemon, native }) => {
  const status: LocalSearchStatusResult = {
    state: "running", selected: true, commit: "abc123", previous: null, pinned: "abc123", update_available: false, offer: null, job: null,
    engines: [], problem: null, licence: "AGPL-3.0", source: "https://github.com/searxng/searxng",
  };
  daemon.on("local_search.status", () => status);
  daemon.config = [{
    key: "web.search", section: "web", label: "Web search provider", description: "", kind: "enum", options: ["none", "local"], default: "local",
    value: "local", source: "default", restart: false,
  }];
  await openOnServer(page, daemon, native);
  await expect(panel(page, "Worktrees").getByText("Not available on a server")).toBeAttached();
  expect(relayed(native, "worktrees.list")).toEqual([]);

  const settings = await openServers(page);
  await settings.getByRole("navigation", { name: "Settings sections" }).getByRole("button", { name: "Web and browser" }).click();
  const card = settings.getByRole("region", { name: "Local search", exact: true });
  await expect(card.getByText("Not available on a server")).toBeVisible();
  await expect(card.getByRole("button", { name: "Remove local search" })).toHaveCount(0);
});
