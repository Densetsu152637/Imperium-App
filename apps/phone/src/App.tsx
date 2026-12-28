import { Badge, LoadingState, Notice, Select, Tabs, tabPanelProps, type TabItem } from "@imperium/ui";
import { Activity as ActivityIcon, Bot, MessagesSquare, Settings as SettingsIcon, ShieldCheck } from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import { describe } from "./bridge/errors.ts";
import type { Native } from "./bridge/native.ts";
import { OpenLink } from "./content.tsx";
import { reportReady } from "./ready.ts";
import { runsOn, selectedComputer, waiting, type ComputerState } from "./state/phone.ts";
import { usePhone, type Phone } from "./state/usePhone.ts";
import { Activity } from "./views/Activity.tsx";
import { Agents } from "./views/PersistentAgents.tsx";
import { Approvals } from "./views/Approvals.tsx";
import { LinkNotice } from "./views/LinkNotice.tsx";
import { Sessions } from "./views/Sessions.tsx";
import { PetCard } from "./views/PetCard.tsx";
import { Settings } from "./views/Settings.tsx";
import { LINK_STATUS } from "./views/status.ts";

type View = "approvals" | "agents" | "sessions" | "activity" | "settings";

const TABS = "phone";

const tabs = (computer: ComputerState): TabItem[] => [
  { id: "approvals", label: "Approvals", icon: ShieldCheck, badge: waiting(computer).length || undefined },
  { id: "sessions", label: "Sessions", icon: MessagesSquare },
  { id: "agents", label: "Agents", icon: Bot },
  { id: "activity", label: "Activity", icon: ActivityIcon },
  { id: "settings", label: "Settings", icon: SettingsIcon },
];

/** Which computer the views show, with where each stands and how many requests wait on it. */
function ComputerSwitcher({ computers, computer, onSelect }: { computers: ComputerState[]; computer: ComputerState; onSelect: (id: string) => void }) {
  const { label, tone } = LINK_STATUS[computer.view.status];
  return (
    <header className="titlebar">
      <Select
        aria-label="Computer"
        value={computer.view.id}
        options={computers.map((item) => {
          const requests = waiting(item).length;
          const status = LINK_STATUS[item.view.status].label;
          return { value: item.view.id, label: item.view.name, description: requests > 0 ? `${status}, ${requests} waiting for you` : status };
        })}
        onChange={onSelect}
      />
      <Badge tone={tone}>{label}</Badge>
    </header>
  );
}

function ShownView({ view, computer, phone }: { view: View; computer: ComputerState; phone: Phone }) {
  const { id } = computer.view;
  const client = phone.client(id);
  switch (view) {
    case "approvals":
      return (
        <Approvals
          approvals={computer.approvals}
          connected={computer.view.status === "connected"}
          onRespond={(approval, approve) => phone.respond(id, approval, approve)}
          onDismiss={(approval) => phone.dismiss(id, approval)}
        />
      );
    case "agents":
      return <Agents client={client} scopes={computer.view.scopes ?? []} />;
    case "sessions":
      return <Sessions sessions={computer.sessions} failed={computer.failure !== null} client={client} interact={computer.view.scopes?.includes("interact") ?? false} onRefresh={() => phone.refresh(id)} elsewhere={(session) => {
        const host = runsOn(phone.state.computers ?? [], id, session);
        const found = host?.sessions?.find((other) => other.session_id === session.session_id);
        return host && found ? { session: found, client: phone.client(host.view.id), interact: host.view.scopes?.includes("interact") ?? false } : null;
      }} />;
    case "activity":
      return <Activity activity={computer.activity} sessions={computer.sessions} client={client} />;
    case "settings":
      return <Settings computers={(phone.state.computers ?? []).map((item) => item.view)} onPair={phone.pair} onUnpair={phone.unpair} />;
  }
}

function Paired({ computer, phone, native }: { computer: ComputerState; phone: Phone; native: Native }) {
  const [view, setView] = useState<View>("approvals");
  const { id } = computer.view;
  const show = (next: string) => {
    setView(next as View);
    // The computer does not announce new sessions to a phone, so the list is asked for again.
    if (next === "sessions" || next === "activity") phone.refresh(id);
  };
  return (
    <>
      <ComputerSwitcher computers={phone.state.computers ?? []} computer={computer} onSelect={phone.select} />
      <PetCard key={computer.view.id} computer={computer.view.id} connected={computer.view.status === "connected"} native={native} />
      <main key={`${id}-${view}`} {...tabPanelProps(TABS, view)}>
        <LinkNotice view={computer.view} onRetry={() => phone.reconnect(id)} onPairAgain={() => setView("settings")} />
        {computer.failure !== null && (
          <Notice
            tone="danger"
            title={`${computer.view.name} did not answer`}
            action={
              <button type="button" className="small" onClick={() => phone.refresh(id)}>
                Try again
              </button>
            }
          >
            {computer.failure}
          </Notice>
        )}
        <ShownView view={view} computer={computer} phone={phone} />
      </main>
      <Tabs className="view-tabs" items={tabs(computer)} value={view} onChange={show} label="Views" idBase={TABS} />
    </>
  );
}

function Unpaired({ phone }: { phone: Phone }) {
  return (
    <main>
      <h1>Imperium</h1>
      <p>Pair this phone with your computer to follow its sessions and answer its requests.</p>
      <Settings computers={[]} onPair={phone.pair} onUnpair={phone.unpair} />
    </main>
  );
}

export function App({ native }: { native: Native }) {
  const phone = usePhone(native);
  const [linkFailure, setLinkFailure] = useState<string | null>(null);
  useEffect(() => {
    void reportReady().catch(() => {
      // The smoke jobs notice the missing log line; the page has nothing else to do about it.
    });
  }, []);
  const openLink = useCallback(
    (url: string) => {
      setLinkFailure(null);
      native.openLink(url).catch((reason: unknown) => setLinkFailure(describe(reason)));
    },
    [native],
  );

  const computer = selectedComputer(phone.state);
  const failure = phone.failure ?? linkFailure;
  return (
    <OpenLink value={openLink}>
      <div className="app">
        {failure !== null && <Notice tone="danger">{failure}</Notice>}
        {computer ? <Paired computer={computer} phone={phone} native={native} /> : phone.state.computers === null ? failure === null && <LoadingState /> : <Unpaired phone={phone} />}
      </div>
    </OpenLink>
  );
}
