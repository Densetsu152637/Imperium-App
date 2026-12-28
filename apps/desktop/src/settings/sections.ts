// The sections of the Settings window, their order and icons.

import { Archive, Bell, BookOpen, Bot, Brain, Download, Feather, Gauge, GitBranch, Globe, HardDrive, Image, Info, Mic, Cpu, Zap, Network, Keyboard, KeyRound, LayoutGrid, MessageSquare, Palette, PawPrint, Plug, Server, ServerCog, Shield, ShieldCheck, Users, SlidersHorizontal, Smartphone, Blocks, Boxes, GitPullRequest, History, Workflow, type LucideIcon, FileCode, Cloud } from "lucide-react";

/**
 * The panes made of daemon settings (`config:<id>` in the sidebar), with their labels. Which
 * registry keys each one shows is [`SECTION_PANES`]: one pane can hold several registry sections.
 */
export const CONFIG_SECTIONS: Record<string, string> = {
  agents: "Agents",
  policy: "Personality",
  models: "Models",
  knowledge: "Knowledge",
  memory: "Memory",
  workflow: "Workflow",
  web: "Web and search",
  media: "Speech",
  images: "Images and video",
  llamacpp: "llama.cpp",
  vllm: "vLLM",
  cursus: "Princeps",
  isolation: "Isolation",
  github: "GitHub",
  pets: "Pets",
  phone: "Phone",
  sessions: "Sessions",
  worktrees: "Worktrees",
};

/**
 * The pane each registry section (a key's first segment, `ConfigEntry.section`) shows in, many to
 * one, so every key is edited in exactly one pane. Keys and their registry sections keep their
 * names; only where they show changes. `mcp` and `extensions` are under Connectors, the daemon's
 * own network keys under Daemon, `workspaces.root` under Data and storage.
 */
export const SECTION_PANES: Record<string, string> = {
  agents: "config:agents",
  harness: "config:agents",
  tools: "config:agents",
  profile: "config:agents",
  ratio: "config:agents",
  escalation: "config:agents",
  initiative: "config:agents",
  context: "config:agents",
  limits: "config:agents",
  scheduler: "config:agents",
  policy: "config:policy",
  models: "config:models",
  routing: "config:models",
  runtime: "config:models",
  hardware: "config:models",
  gpu: "config:models",
  knowledge: "config:knowledge",
  memory: "config:memory",
  workflow: "config:workflow",
  web: "config:web",
  media: "config:images",
  voice: "config:media",
  isolation: "config:isolation",
  github: "config:github",
  pets: "config:pets",
  phone: "config:phone",
  sessions: "config:sessions",
  resume: "config:sessions",
  attachments: "config:sessions",
  terminal: "config:sessions",
  files: "config:sessions",
  worktrees: "config:worktrees",
  workspaces: "data",
  daemon: "daemon",
  mcp: "connectors",
  extensions: "connectors",
  permissions: "permissions",
  budgets: "budgets",
  editor: "editor",
  update: "updates",
  plan: "config:agents",
  eval: "config:agents",
  browser: "config:web",
  handover: "config:sessions",
  api: "api",
  pool: "pool",
};

/**
 * Key prefixes that show in another pane than the rest of their registry section (the longest
 * matching prefix wins, before [`SECTION_PANES`]).
 */
export const PREFIX_PANES: Record<string, string> = {
  "runtime.llamacpp.": "config:llamacpp",
  "runtime.vllm.": "config:vllm",
  "runtime.cursus.": "config:cursus",
  "voice.input.key": "shortcuts",
  "voice.input.mode": "shortcuts",
};

/** Keys that show in another pane than their registry section's. */
export const KEY_PANES: Record<string, string> = {
  "routing.knowledge_model": "config:knowledge",
};

/**
 * Keys no pane shows. `sessions.worktree_dir` is deprecated: Settings → Worktrees offers to move
 * it into `worktrees.*` (`worktrees.location`). `imperium config set` still takes it.
 */
export const HIDDEN_KEYS: ReadonlySet<string> = new Set(["sessions.worktree_dir"]);

/** Panes whose own controls edit their keys (`api.set`), so no generic rows are added there. */
export const OWN_CONTROL_PANES: ReadonlySet<string> = new Set(["api"]);

/** The pane a daemon setting shows in; undefined for a hidden key or an unmapped section. */
export function paneOf(entry: { key: string; section: string }): string | undefined {
  if (HIDDEN_KEYS.has(entry.key)) return undefined;
  return KEY_PANES[entry.key] ?? prefixPane(entry.key) ?? SECTION_PANES[entry.section];
}

function prefixPane(key: string): string | undefined {
  const prefix = Object.keys(PREFIX_PANES)
    .filter((candidate) => key.startsWith(candidate))
    .sort((a, b) => b.length - a.length)[0];
  return prefix === undefined ? undefined : PREFIX_PANES[prefix];
}

/** The daemon settings `pane` shows, in the daemon's order. */
export function paneEntries<E extends { key: string; section: string }>(entries: E[], pane: string): E[] {
  return entries.filter((entry) => paneOf(entry) === pane);
}

/** Whether every word of `query` is in one of `texts` (case-insensitive). */
export function matchesWords(query: string, ...texts: string[]): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const haystack = texts.join(" ").toLowerCase();
  return words.every((word) => haystack.includes(word));
}

/**
 * The daemon settings a search finds: by label, description, key, and the label of the pane the
 * key shows in. Hidden keys are never found.
 */
export function searchEntries<E extends { key: string; section: string; label: string; description: string }>(
  entries: E[],
  query: string,
): E[] {
  return entries.filter((entry) => {
    const pane = paneOf(entry);
    if (!pane) return false;
    return matchesWords(query, entry.label, entry.description, entry.key, paneLabel(pane));
  });
}

/** A pane's label, for search. */
export function paneLabel(pane: string): string {
  const config = pane.startsWith("config:") ? CONFIG_SECTIONS[pane.slice("config:".length)] : undefined;
  return config ?? [...APP_SECTIONS, SERVERS_SECTION, POOL_SECTION, PERMISSIONS_SECTION, BUDGETS_SECTION, API_SECTION, CLOUD_SECTION, TEAM_SECTION, ...TAIL_SECTIONS].find((s) => s.id === pane)?.label ?? pane;
}

export type Section = { id: string; label: string; group: string };

export const APP_SECTIONS: Section[] = [
  { id: "general", label: "General", group: "Imperium" },
  { id: "appearance", label: "Appearance", group: "Imperium" },
  { id: "chat", label: "Chat", group: "Imperium" },
  { id: "notifications", label: "Notifications", group: "Imperium" },
  { id: "panels", label: "Panels", group: "Imperium" },
  { id: "mods", label: "Mods", group: "Imperium" },
  { id: "shortcuts", label: "Keyboard", group: "Imperium" },
  { id: "editor", label: "Editor", group: "Imperium" },
  { id: "daemon", label: "Daemon", group: "Imperium" },
  { id: "updates", label: "Updates", group: "Imperium" },
  { id: "connectors", label: "Connectors", group: "Imperium" },
  { id: "remote", label: "Away from home", group: "Imperium" },
];

export const SERVERS_SECTION: Section = { id: "servers", label: "Servers", group: "Agent and daemon" };

export const POOL_SECTION: Section = { id: "pool", label: "Machine pool", group: "Agent and daemon" };

export const PERMISSIONS_SECTION: Section = { id: "permissions", label: "Permissions", group: "Agent and daemon" };

export const BUDGETS_SECTION: Section = { id: "budgets", label: "Budgets", group: "Agent and daemon" };

export const API_SECTION: Section = { id: "api", label: "API", group: "Agent and daemon" };

export const CLOUD_SECTION: Section = { id: "cloud", label: "Imperium Cloud", group: "Agent and daemon" };

export const AGENT_CHANGES_SECTION: Section = { id: "agent-changes", label: "Changes by agents", group: "Agent and daemon" };

export const TEAM_SECTION: Section = { id: "team", label: "Team", group: "Agent and daemon" };

export const TAIL_SECTIONS: Section[] = [
  { id: "data", label: "Data and storage", group: "About" },
  { id: "about", label: "About", group: "About" },
];

/** The Panels section's icon, which the main window's panel-editor toggle uses too. */
export const PANELS_ICON: LucideIcon = LayoutGrid;

/** One icon per section, in the same line style as the rest of the app. */
export const SECTION_ICONS: Record<string, LucideIcon> = {
  pool: Network,
  general: SlidersHorizontal,
  remote: Smartphone,
  appearance: Palette,
  chat: MessageSquare,
  notifications: Bell,
  panels: PANELS_ICON,
  mods: Blocks,
  shortcuts: Keyboard,
  editor: FileCode,
  daemon: Server,
  servers: ServerCog,
  updates: Download,
  connectors: Plug,
  data: HardDrive,
  permissions: ShieldCheck,
  budgets: Gauge,
  api: KeyRound,
  cloud: Cloud,
  "agent-changes": History,
  team: Users,
  about: Info,
  "config:agents": Bot,
  "config:policy": Feather,
  "config:models": Boxes,
  "config:knowledge": BookOpen,
  "config:memory": Brain,
  "config:workflow": Workflow,
  "config:web": Globe,
  "config:media": Mic,
  "config:images": Image,
  "config:llamacpp": Cpu,
  "config:vllm": Zap,
  "config:cursus": Cpu,
  "config:isolation": Shield,
  "config:github": GitPullRequest,
  "config:pets": PawPrint,
  "config:phone": Smartphone,
  "config:sessions": Archive,
  "config:worktrees": GitBranch,
};

/** Sections by id and label, for the command palette's "Settings: …" commands. */
export const SETTINGS_SECTIONS: { id: string; label: string }[] = [
  ...APP_SECTIONS,
  SERVERS_SECTION,
  POOL_SECTION,
  ...Object.entries(CONFIG_SECTIONS).map(([id, label]) => ({ id: `config:${id}`, label })),
  PERMISSIONS_SECTION,
  BUDGETS_SECTION,
  API_SECTION,
  CLOUD_SECTION,
  AGENT_CHANGES_SECTION,
  TEAM_SECTION,
  ...TAIL_SECTIONS,
];

/** One entry of the Settings sidebar: the sections (above) it shows, each under its own sub-heading. */
export type SettingsPage = { label: string; group: string; parts: string[] };

/** The sidebar, in order. A page's first part names it (its icon and what choosing it shows). */
export const SETTINGS_PAGES: SettingsPage[] = [
  { label: "General", group: "App", parts: ["general", "chat"] },
  { label: "Appearance", group: "App", parts: ["appearance"] },
  { label: "Panels", group: "App", parts: ["panels"] },
  { label: "Notifications", group: "App", parts: ["notifications"] },
  { label: "Keyboard", group: "App", parts: ["shortcuts"] },
  { label: "Editor", group: "App", parts: ["editor"] },
  { label: "Speech", group: "App", parts: ["config:media"] },
  { label: "Pets", group: "App", parts: ["config:pets"] },
  { label: "Mods", group: "App", parts: ["mods"] },
  { label: "Imperium Cloud", group: "Account", parts: ["cloud"] },
  { label: "Devices", group: "Account", parts: ["remote", "pool"] },
  { label: "Team", group: "Account", parts: ["team"] },
  { label: "Agents and workflow", group: "Agents", parts: ["config:agents", "config:workflow"] },
  { label: "Personality", group: "Agents", parts: ["config:policy"] },
  { label: "Knowledge and memory", group: "Agents", parts: ["config:knowledge", "config:memory"] },
  { label: "Permissions", group: "Agents", parts: ["permissions", "config:isolation"] },
  { label: "Budgets", group: "Agents", parts: ["budgets"] },
  { label: "Images and video", group: "Agents", parts: ["config:images"] },
  { label: "Models", group: "Models", parts: ["config:models"] },
  { label: "llama.cpp", group: "Models", parts: ["config:llamacpp"] },
  { label: "vLLM", group: "Models", parts: ["config:vllm"] },
  { label: "Princeps", group: "Models", parts: ["config:cursus"] },
  { label: "Connectors", group: "Connections", parts: ["connectors"] },
  { label: "Web and search", group: "Connections", parts: ["config:web"] },
  { label: "GitHub", group: "Connections", parts: ["config:github"] },
  { label: "Sessions", group: "System", parts: ["config:sessions"] },
  { label: "Worktrees", group: "System", parts: ["config:worktrees"] },
  { label: "Data and changes", group: "System", parts: ["data", "agent-changes"] },
  { label: "Daemon", group: "System", parts: ["daemon"] },
  { label: "Self-hosting", group: "System", parts: ["servers", "api", "config:phone"] },
  { label: "Updates and about", group: "System", parts: ["updates", "about"] },
];

/** The sidebar with only the sections `available` allows; a page with none is left out. */
export function settingsPages(available: (part: string) => boolean): SettingsPage[] {
  return SETTINGS_PAGES.map((page) => ({ ...page, parts: page.parts.filter(available) })).filter((page) => page.parts.length > 0);
}

/** Which entry of the sidebar's `count` a key moves to from the focused one; null for any other key. */
export function navKeyTarget(key: string, index: number, count: number): number | null {
  if (count === 0) return null;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  if (key === "ArrowDown" || key === "ArrowRight") return (index + 1) % count;
  if (key === "ArrowUp" || key === "ArrowLeft") return (index - 1 + count) % count;
  return null;
}
