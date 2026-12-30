// A native-command stand-in exercises the actual desktop renderer without real servers or credentials.
import type { AgentEvent, ConfigEntry, McpServerInfo, PermissionRule, SessionMergeResult, SessionMoveResult, SessionSummary } from "@imperium/protocol";
import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures.ts";
import { fakeEnvironment, fakeSession } from "./fake-daemon.ts";
import { fakeConnectors } from "./fake-data.ts";
import { choose, messageBox, openApp, panel } from "./journeys/journey.ts";
import { openServers, pretendServer, relayed, switchFromAnotherWindow } from "./server-window.ts";

const profile = {
  name: "example",
  target: { kind: "tls", url: "wss://example.test/rpc", pin: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=" },
};

test("an authenticated server hides session Delete and both Move actions until the local daemon is selected", async ({ page, native, daemon }) => {
  daemon.environments = [fakeEnvironment("env-demo", "demo", "/work/demo"), fakeEnvironment("env-tools", "tools", "/work/tools")];
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [profile] }));

  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  const badge = page.getByRole("banner").getByText("Server", { exact: true });
  await expect(badge).toBeVisible();
  expect(await page.evaluate(() => localStorage.getItem("imperium.desktopServer"))).toBe("example");
  const opened = native.calls.find(({ command, args }) => command === "remote_open" && args.name === "example");
  expect(opened?.args.name).toBe("example");
  expect(opened?.args.handle).toEqual(expect.any(String));
  expect(opened?.args).not.toHaveProperty("token");
  await expect(settings.getByRole("textbox", { name: /token|credential/i })).toHaveCount(0);

  await settings.getByRole("button", { name: "Close settings" }).click();
  const projects = panel(page, "Projects");
  const sessionRow = projects.getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first();
  const sessionMenu = projects.getByRole("button", { name: "More for Fix the parser" });
  const toolsMenu = projects.getByRole("button", { name: "More for tools", exact: true });
  await sessionRow.click();
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Move to project…" })).toHaveCount(0);
  await expect(page.getByRole("menuitem", { name: "Archive", exact: true })).toBeVisible();
  await page.keyboard.press("Escape");
  await toolsMenu.click();
  await expect(page.getByRole("menuitem", { name: "Edit", exact: true })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move the open session here…" })).toHaveCount(0);
  await page.keyboard.press("Escape");

  const returning = await openServers(page);
  await returning.getByRole("button", { name: "Use local daemon" }).click();
  await expect(badge).toHaveCount(0);
  await returning.getByRole("button", { name: "Close settings" }).click();
  await sessionRow.click();
  await sessionMenu.click();
  await expect(page.getByRole("menuitem", { name: "Delete…" })).toBeVisible();
  await expect(page.getByRole("menuitem", { name: "Move to project…" })).toBeEnabled();
  await page.keyboard.press("Escape");
  await toolsMenu.click();
  await expect(page.getByRole("menuitem", { name: "Move the open session here…" })).toBeEnabled();
  expect(native.calls.filter(({ command }) => command === "remote_close").map(({ args }) => args.handle)).toContain(opened?.args.handle);
});

test("native pin refusal never publishes a server client or starts a relay call", async ({ page, native }) => {
  native
    .on("remote_profiles", () => ({ ssh: false, profiles: [profile] }))
    .on("remote_open", ({ name }) => { if (name) throw new Error("The server key does not match the saved pin."); return null; })
    .on("remote_call", () => { throw new Error("The relay unexpectedly sent a call."); })
    .on("remote_close", () => null);
  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Connect to example" }).click();
  await expect(settings.getByText(/does not match the saved pin/)).toBeVisible();
  await expect(page.getByRole("banner").getByText("Server", { exact: true })).toHaveCount(0);
  expect(native.calls.some(({ command }) => command === "remote_call")).toBe(false);
});

// Allow the renderer to process the resolved native bridge call and paint its result.
const flushFrame = (page: Page) => page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done()))));

function delayed<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((finish) => { resolve = finish; });
  return { promise, resolve };
}

test("server Allow, Deny and questions use the relay and wait for acknowledgement", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  const history: AgentEvent[] = [
    { agent_id: "root", event: { type: "permission_requested", request_id: 7, tool: "write_file", summary: "write allow.txt" } },
    { agent_id: "root", event: { type: "permission_requested", request_id: 8, tool: "write_file", summary: "write deny.txt" } },
    { agent_id: "root", event: {
      type: "questions_asked",
      request_id: 9,
      questions: [{ question: "Which branch?", options: [], recommended: "main" }],
    } },
  ];
  daemon.on("session.subscribe", () => ({ history }));
  const permission = delayed<Record<string, never>>();
  const questions = delayed<Record<string, never>>();
  let firstAttempt = true;
  daemon.on("session.respond", (params) => {
    if ((params as { request_id: number }).request_id === 8) return {};
    if (firstAttempt) {
      firstAttempt = false;
      return null;
    }
    return permission.promise;
  });
  daemon.on("session.answer", () => questions.promise);

  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const session = panel(page, "Session");
  const allow = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write allow.txt" });
  const deny = session.getByRole("group", { name: "Permission request" }).filter({ hasText: "write deny.txt" });
  await allow.getByRole("button", { name: "Allow", exact: true }).click();
  await expect(page.getByText("Imperium Core did not acknowledge the answer.", { exact: true }).first()).toBeVisible();
  await expect(allow.getByRole("button", { name: "Allow", exact: true })).toBeVisible();
  await allow.getByRole("button", { name: "Allow", exact: true }).click();
  await expect.poll(() => daemon.called("session.respond").length).toBe(2);
  await expect(allow.getByRole("button", { name: "Allow", exact: true })).toBeVisible();
  permission.resolve({});
  await expect(allow.getByText("Allowed", { exact: true })).toBeVisible();

  await deny.getByRole("button", { name: "Deny", exact: true }).click();
  await expect(deny.getByText("Denied", { exact: true })).toBeVisible();
  const form = session.getByRole("form", { name: "Questions from the agent" });
  await form.getByRole("textbox", { name: "Which branch?" }).fill("release");
  await form.getByRole("button", { name: "Send answers" }).click();
  await expect.poll(() => daemon.called("session.answer").length).toBe(1);
  await expect(form.getByRole("button", { name: "Send answers" })).toBeVisible();
  questions.resolve({});
  await expect(form.getByText("Answered", { exact: true })).toBeVisible();

  expect(native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.respond").map(({ args }) => args.params)).toEqual([
    { session_id: "s1", request_id: 7, decision: "allow" },
    { session_id: "s1", request_id: 7, decision: "allow" },
    { session_id: "s1", request_id: 8, decision: "deny" },
  ]);
  expect(native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.answer").map(({ args }) => args.params)).toEqual([
    { session_id: "s1", request_id: 9, answers: ["release"] },
  ]);
});

test("a widened server branch previews and merges over its relay despite a late local reply for the same branch", async ({ page, daemon, native }) => {
  const localBranch: SessionSummary = {
    ...fakeSession("s1", "Local branch"),
    reaches_further: true,
    branched_from: { session_id: "s0", at: 0 },
    worktrees: [{
      folder: "/work/demo",
      path: "/work/demo-branch",
      branch: "imperium/demo-branch",
      repo: "/work/demo",
    }],
  };
  const source = fakeSession("s0", "Source");
  daemon.sessions = [localBranch, source];
  const localPreview = delayed<SessionMergeResult>();
  daemon.on("session.merge", () => localPreview.promise);
  await pretendServer(native, daemon);
  native.on("remote_call", async ({ method, params }) => {
    if (method === "session.list") return { sessions: [{ ...localBranch, title: "Server branch" }, source] };
    if (method === "session.merge") {
      const { dry_run, archive_branch } = params as { dry_run: boolean; archive_branch: boolean };
      return {
        merged: !dry_run, archived: archive_branch,
        repos: [{ repo: "/work/demo", changed: ["server-preview.txt"], conflicts: [], skipped_secrets: [], skipped_submodules: [] }],
      } satisfies SessionMergeResult;
    }
    const reply = await daemon.dispatch(String(method), params);
    if ("error" in reply) throw new Error(reply.error.message);
    return reply.result;
  });

  await openApp(page);
  const merge = page.getByRole("dialog", { name: "Merge branch" });
  await page.getByRole("button", { name: "Merge into source…" }).click();
  await expect.poll(() => daemon.called("session.merge").length).toBe(1);
  await expect(merge.getByText("Working out what would change…")).toBeVisible();

  await switchFromAnotherWindow(page);
  await expect(merge).toHaveCount(0);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Server branch/ }).first().click();
  await page.getByRole("button", { name: "Merge into source…" }).click();
  await expect(merge.getByText("Changed: server-preview.txt")).toBeVisible();

  localPreview.resolve({ merged: false, archived: false, repos: [], nothing_to_merge: "stale local preview" });
  await flushFrame(page);
  await expect(merge.getByText("Changed: server-preview.txt")).toBeVisible();
  await expect(merge.getByText("Nothing to merge: stale local preview")).toHaveCount(0);
  await merge.getByRole("checkbox", { name: "Archive the branch after merging" }).check();
  await merge.getByRole("button", { name: "Merge", exact: true }).click();
  await expect(merge.getByText(/Merged 1 file into the source/)).toBeVisible();

  const relayCalls = native.calls.filter(({ command, args }) => command === "remote_call" && args.method === "session.merge");
  expect(relayCalls.map(({ args }) => args.params)).toEqual([
    { session_id: "s1", dry_run: true, archive_branch: false },
    { session_id: "s1", dry_run: false, archive_branch: true },
  ]);
  expect(relayCalls[0]?.args.handle).toBe(relayCalls[1]?.args.handle);
  expect(daemon.called("session.merge")).toEqual([{ session_id: "s1", dry_run: true, archive_branch: false }]);
});

test("a pending move completion cannot move the new server's copy of the session", async ({ page, daemon, native }) => {
  daemon.environments = [fakeEnvironment("env-demo", "demo", "/work/demo"), fakeEnvironment("env-tools", "tools", "/work/tools")];
  const oldMove = delayed<SessionMoveResult>();
  daemon.on("session.move", () => oldMove.promise);
  await pretendServer(native, daemon);
  await openApp(page);
  const projects = panel(page, "Projects");
  await projects.getByRole("button", { name: "More for Fix the parser" }).click();
  await page.getByRole("menuitem", { name: "Move to project…" }).click();
  const move = page.getByRole("dialog", { name: "Move session" });
  await move.getByRole("button", { name: "Move session", exact: true }).click();
  await expect.poll(() => daemon.called("session.move").length).toBe(1);
  await switchFromAnotherWindow(page);
  await expect(move).toHaveCount(0);

  oldMove.resolve({ moved: true, widens: [] });
  await flushFrame(page);
  const demo = projects.getByRole("list", { name: "Sessions in demo" });
  await expect(demo.getByRole("button", { name: /Fix the parser/ }).first()).toBeVisible();
  await expect(projects.getByRole("list", { name: "Sessions in tools" }).getByRole("button", { name: /Fix the parser/ })).toHaveCount(0);
});

test("a server session that reaches further is created, sent to, answered and switched over the relay", async ({ page, daemon, native }) => {
  const rule: PermissionRule = { tool: "run_command", pattern: "git status", action: "allow" };
  daemon.environments = [{ ...fakeEnvironment("env-demo", "demo", "/work/demo"), permissions: { grants: [], rules: [rule] } }];
  daemon.sessions = [{ ...fakeSession("s1", "Fix the parser"), reaches_further: true }];
  await pretendServer(native, daemon);
  const asked = (request_id: number, summary: string, extra: object): AgentEvent =>
    ({ agent_id: "root", event: { type: "permission_requested", request_id, tool: "run_command", summary, ...extra } }) as AgentEvent;
  const options = ["allow", "allow_always", "allow_and_switch_mode", "deny"];
  daemon.on("session.subscribe", (params) => ({
    history: (params as { session_id: string }).session_id === "s1"
      ? [
          asked(1, "git status", { options, suggested_rules: [rule] }),
          asked(2, "git diff", { options, suggested_rules: [rule] }),
          // A daemon that predates `options`: the rule is saved first, then the request answered.
          asked(3, "git log", { suggested_rule: rule }),
        ]
      : [],
  }));
  daemon.on("session.respond", () => ({}));
  daemon.on("permissions.add_rule", () => ({}));
  daemon.on("session.send", () => ({ queued: false }));

  await openApp(page);
  await switchFromAnotherWindow(page);
  await panel(page, "Projects").getByRole("list", { name: "Sessions in demo" }).getByRole("button", { name: /Fix the parser/ }).first().click();
  const session = panel(page, "Session");
  const request = (summary: string) => session.getByRole("group", { name: "Permission request" }).filter({ hasText: summary });

  await request("git status").getByRole("button", { name: "Always…" }).click();
  await request("git status").getByRole("button", { name: "Always allow git status" }).click();
  await expect(request("git status").getByText("Always allowed", { exact: true })).toBeVisible();
  await request("git diff").getByRole("button", { name: "Always…" }).click();
  await request("git diff").getByRole("button", { name: "Allow and switch to auto mode" }).click();
  await expect(request("git diff").getByRole("button", { name: "Allow", exact: true })).toHaveCount(0);
  await request("git log").getByRole("button", { name: "Always…" }).click();
  await request("git log").getByRole("button", { name: "Always allow git status" }).click();
  await expect(request("git log").getByRole("button", { name: "Allow", exact: true })).toHaveCount(0);
  expect(relayed(native, "session.respond")).toEqual([
    { session_id: "s1", request_id: 1, decision: { allow_always: { rules: [rule] } } },
    { session_id: "s1", request_id: 2, decision: "allow_and_switch_mode" },
    { session_id: "s1", request_id: 3, decision: "allow" },
  ]);
  expect(relayed(native, "permissions.add_rule")).toEqual([{ session_id: "s1", rule }]);

  await choose(page, session, "Permission mode", /^Accept edits/);
  await expect(session.getByRole("combobox", { name: "Permission mode" })).toHaveText(/Accept edits/);
  expect(relayed(native, "session.control")).toEqual([expect.objectContaining({ session_id: "s1", action: "set_permission_mode", permission_mode: "accept_edits" })]);

  // The server refuses a session's mode to every connection, so the choice is locked and says so.
  const mode = session.getByRole("combobox", { name: "Session mode" });
  await expect(mode).toHaveAccessibleDescription("A server does not let a connection change a session's mode");
  await mode.press("Enter");
  await expect(page.getByRole("listbox", { name: "Session mode" })).toHaveCount(0);

  await messageBox(page).fill("Carry on");
  await session.getByRole("button", { name: "Send" }).click();
  await expect.poll(() => relayed(native, "session.send")).toEqual([expect.objectContaining({ session_id: "s1", text: "Carry on" })]);

  await panel(page, "Projects").getByRole("button", { name: "New session" }).click();
  await session.getByLabel("First message").fill("Start here");
  await session.getByRole("button", { name: "Start session" }).click();
  await expect.poll(() => relayed(native, "session.create")).toEqual([{ environment_id: "env-demo" }]);
  await expect.poll(() => relayed(native, "session.send")).toEqual([
    expect.objectContaining({ session_id: "s1", text: "Carry on" }),
    expect.objectContaining({ session_id: "s2", text: "Start here" }),
  ]);
  // Every one of them reached the daemon once, by the relay and not by the app's local connection.
  for (const method of ["session.respond", "permissions.add_rule", "session.control", "session.send", "session.create"]) {
    expect(daemon.called(method)).toEqual(relayed(native, method));
  }
});

test("an approval on a server is answered over the relay", async ({ page, daemon, native }) => {
  await pretendServer(native, daemon);
  daemon.on("approvals.list", () => ({ approvals: [{ id: 9, kind: "push", summary: "Push fix/parser to origin", requested_at: new Date().toISOString() }] }));
  daemon.on("approvals.respond", () => ({ found: true }));
  await openApp(page);
  await switchFromAnotherWindow(page);
  const approvals = page.getByRole("region", { name: /^Waiting on you \(/ });
  await approvals.getByRole("button", { name: "Allow", exact: true }).click();
  await expect(approvals.getByText("Push fix/parser to origin")).toHaveCount(0);
  expect(relayed(native, "approvals.respond")).toEqual([{ id: 9, approve: true }]);
});

test("settings a server refuses are read-only and say why, and the others are saved on it", async ({ page, daemon, native }) => {
  const entry = { section: "harness", description: "", kind: "bool", options: [], default: false, value: true, source: "user", restart: false } as const;
  const rows: ConfigEntry[] = [
    { ...entry, options: [], key: "terminal.example", section: "terminal", label: "Example the server refuses" },
    { ...entry, options: [], key: "harness.example", label: "Example of the user's own" },
  ];
  daemon.config = rows;
  daemon.on("config.set", (params) => {
    const { key, value } = params as { key: string; value: unknown };
    return { entry: { ...rows.find((row) => row.key === key), value }, restart: false, overridden: false };
  });
  daemon.on("budgets.set", (params) => ({ settings: params, status: [] }));
  daemon.on("permissions.set", (params) => ({ global: params, presets: [] }));
  await pretendServer(native, daemon);
  native.on("remote_profiles", () => ({ ssh: false, profiles: [profile] }));
  await openApp(page);
  await switchFromAnotherWindow(page);
  const settings = await openServers(page);
  await expect(settings.getByRole("button", { name: "Connect to example" })).toBeVisible();
  const search = settings.getByRole("searchbox", { name: "Search settings" });
  await search.fill("Example");
  await expect(settings.getByText("Some settings are read-only on a server")).toBeVisible();
  await expect(settings.getByRole("switch", { name: "Example the server refuses" })).toBeDisabled();
  await expect(settings.getByRole("button", { name: "Reset Example the server refuses to its default" })).toHaveCount(0);
  const own = settings.getByRole("switch", { name: "Example of the user's own" });
  await own.click();
  await expect(own).not.toBeChecked();
  expect(relayed(native, "config.set")).toEqual([{ key: "harness.example", value: false }]);
  await search.fill("");

  const sections = settings.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: "Permissions", exact: true }).click();
  // The folder picker shows this computer's folders, so a path is typed.
  await expect(settings.getByRole("button", { name: "Add folder" })).toHaveCount(0);
  await settings.getByRole("textbox", { name: "Path to grant" }).fill("/srv/shared");
  await settings.getByRole("button", { name: "Add path" }).click();
  await settings.locator('[data-part="permissions"]').getByRole("button", { name: "Save", exact: true }).click();
  await expect.poll(() => relayed(native, "permissions.set")).toEqual([{ grants: [expect.objectContaining({ path: "/srv/shared" })], rules: [] }]);

  await sections.getByRole("button", { name: "Budgets", exact: true }).click();
  await settings.getByRole("button", { name: "Add budget" }).click();
  await settings.locator('[data-part="budgets"]').getByRole("button", { name: "Save", exact: true }).click();
  await expect.poll(() => relayed(native, "budgets.set")).toEqual([expect.objectContaining({ limits: [expect.objectContaining({ window: "monthly" })] })]);
  for (const method of ["config.set", "permissions.set", "budgets.set"]) expect(daemon.called(method)).toEqual(relayed(native, method));
});

test("a server that cannot be reached offers its settings and the local daemon", async ({ page, native }) => {
  native
    .on("remote_profiles", () => ({ ssh: false, profiles: [{ ...profile, credential: "remote.desktop.0123" }] }))
    .on("remote_open", ({ name }) => { if (name) throw new Error("The server took too long to answer."); return null; })
    .on("remote_close", () => null);
  await page.addInitScript(() => localStorage.setItem("imperium.desktopServer", "example"));
  await page.goto("/");
  const banner = page.getByRole("status").filter({ hasText: "Imperium Core is not connected." });
  await expect(banner.getByRole("button", { name: "Retry" })).toBeVisible();
  await banner.getByRole("button", { name: "Server settings" }).click();
  const settings = page.getByRole("dialog", { name: "Settings" });
  await expect(settings.getByText("imperium secret set remote.desktop.0123")).toBeVisible();
  await settings.getByRole("button", { name: "Close settings" }).click();
  await banner.getByRole("button", { name: "Use local daemon" }).click();
  await expect(banner).toHaveCount(0);
  await expect(panel(page, "Projects").getByRole("list", { name: "Sessions in demo" })).toBeVisible();
});

test("a server whose credential cannot be deleted stays listed with the error", async ({ page, native }) => {
  native.on("remote_profiles", ({ action }) => {
    if ((action as { action: string }).action === "remove") throw new Error("Could not delete the server credential, so the server was not removed.");
    return { ssh: false, profiles: [profile] };
  });
  await openApp(page);
  const settings = await openServers(page);
  await settings.getByRole("button", { name: "Remove example" }).click();
  await expect(settings.getByText(/Could not delete the server credential/)).toBeVisible();
  await expect(settings.getByRole("button", { name: "Connect to example" })).toBeVisible();
});

const localServer: McpServerInfo = {
  name: "notes",
  config: {
    command: "notes-server", args: [], env: {}, secret_env: { NOTES_TOKEN: "mcp.notes.notes_token" }, url: null, headers: {},
    bearer_secret: null, allow: [], enabled: true, timeout_s: null, catalog: null,
  },
  status: { state: "connected", tools: ["search"], error: null, checked_at: null, missing_secrets: [], sign_in: null },
};

async function openConnectors(page: Page) {
  await page.getByRole("banner").getByRole("button", { name: "Extensions" }).click();
  return page.getByRole("dialog", { name: "Extensions" });
}

test("a connector saved on this computer after a switch to a server is not tested there", async ({ page, daemon, native }) => {
  const connectors = fakeConnectors(daemon);
  connectors.servers.push(structuredClone(localServer));
  const save = delayed<{ server: McpServerInfo }>();
  daemon.on("mcp.save", () => save.promise);
  await pretendServer(native, daemon);
  await openApp(page);
  const window = await openConnectors(page);
  await window.getByRole("button", { name: "More for notes" }).click();
  await page.getByRole("menuitem", { name: "Configure" }).click();
  await window.getByRole("button", { name: "Save" }).click();
  await expect.poll(() => daemon.called("mcp.save").length).toBe(1);
  await switchFromAnotherWindow(page);

  save.resolve({ server: structuredClone(localServer) });
  await flushFrame(page);
  expect(daemon.called("mcp.test")).toHaveLength(0);
  await expect(window.getByText(/Connection test for/)).toHaveCount(0);
});
