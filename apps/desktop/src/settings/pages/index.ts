// Which component draws each section id. A section's body is edited only in its own page file.

import type { ComponentType } from "react";
import { CloudPage, TeamPage } from "./AccountPage";
import { AgentsPage, BudgetsPage, PermissionsPage, WorkflowPage } from "./AgentsPage";
import { AppearancePage } from "./AppearancePage";
import { PoolPage, RemotePage } from "./DevicesPage";
import { EditorPage } from "./EditorPage";
import { GeneralPage } from "./GeneralPage";
import { ImagesPage } from "./ImagesPage";
import { KeyboardPage } from "./KeyboardPage";
import { ModelsPage } from "./ModelsPage";
import { ModsPage } from "./ModsPage";
import { NotificationsPage } from "./NotificationsPage";
import { PanelsPage } from "./PanelsPage";
import { RuntimePage } from "./RuntimePages";
import { ApiPage, OwnNetworkPhone, ServersPage } from "./SelfHostingPage";
import { SpeechPage } from "./SpeechPage";
import { AgentChangesPage, ConfigPage, ConnectorsPage, DaemonPage, DataPage } from "./SystemPages";
import { AboutPage, UpdatesPage } from "./UpdatesPage";
import { WebPage } from "./WebPage";
import { WorktreesPage } from "./WorktreesPage";

export const PAGE_BODIES: Record<string, ComponentType<{ id: string }>> = {
  general: GeneralPage,
  chat: GeneralPage,
  appearance: AppearancePage,
  panels: PanelsPage,
  notifications: NotificationsPage,
  shortcuts: KeyboardPage,
  editor: EditorPage,
  "config:media": SpeechPage,
  "config:pets": ConfigPage,
  mods: ModsPage,
  cloud: CloudPage,
  "config:phone": OwnNetworkPhone,
  remote: RemotePage,
  pool: PoolPage,
  team: TeamPage,
  "config:agents": AgentsPage,
  "config:workflow": WorkflowPage,
  "config:policy": ConfigPage,
  "config:knowledge": ConfigPage,
  "config:memory": ConfigPage,
  permissions: PermissionsPage,
  "config:isolation": ConfigPage,
  budgets: BudgetsPage,
  "config:images": ImagesPage,
  "config:models": ModelsPage,
  "config:llamacpp": RuntimePage,
  "config:vllm": RuntimePage,
  "config:cursus": RuntimePage,
  connectors: ConnectorsPage,
  "config:web": WebPage,
  "config:github": ConfigPage,
  "config:sessions": ConfigPage,
  "config:worktrees": WorktreesPage,
  data: DataPage,
  "agent-changes": AgentChangesPage,
  daemon: DaemonPage,
  servers: ServersPage,
  api: ApiPage,
  updates: UpdatesPage,
  about: AboutPage,
};
