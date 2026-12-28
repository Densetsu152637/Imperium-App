// The Plugins window's body: the trust view, a plugin's detail, Browse, Marketplaces or Installed.

import { Puzzle } from "lucide-react";
import type { SuggestedMarketplace } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { BrowseView, DetailView } from "./BrowseView";
import { InstalledView } from "./InstalledView";
import { MarketplacesView } from "./MarketplacesView";
import { SuggestionsView } from "./SuggestionsView";
import { TrustView } from "./TrustView";
import { installedById, listingState, plain } from "./model";
import type { installedActions, marketplaceActions, trustActions } from "./pluginsActions";
import type { PluginsState, TrustState } from "./pluginsState";
import { approvalSource, folderName, platformReason } from "./trust";

/** The actions the body's views call. */
export interface BodyActions {
  market: ReturnType<typeof marketplaceActions>;
  trust: ReturnType<typeof trustActions>;
  inst: ReturnType<typeof installedActions>;
  /** Opens the detail of a plugin. */
  open: (id: string) => void;
  /** Reviews a suggested marketplace in the draft form. */
  review: (offer: SuggestedMarketplace) => void;
  /** Searches the plugins for an id. */
  find: (id: string) => void;
}

/** The trust view of the plugin being approved, installed or updated, while it is read. */
function TrustBody({ s, a, trust, server }: { s: PluginsState; a: BodyActions; trust: TrustState; server: boolean }) {
  const { installed, blocked, busy, setTrust } = s;
  const { data } = trust;
  if (!data) return <LoadingState label="Reading what this plugin runs…" />;
  return (
    <TrustView
      preview={data.preview}
      action={trust.action}
      diff={data.diff}
      blocked={server ? "Plugin approval is unavailable on a server." : blocked ?? platformReason(navigator.userAgent)}
      busy={busy !== null}
      onApprove={() => void a.trust.approve(trust)}
      onWithoutApproval={() => void a.trust.withoutApproval(trust, data.preview)}
      onUpdate={() => void a.trust.openTrust("update", trust.id, trust.name, installed?.plugins.find((p) => p.id === trust.id)?.commit ?? null)}
      onBack={() => setTrust(null)}
    />
  );
}

/** Browse: one plugin's detail, or the offers and the listing. */
function BrowseBody({ s, a }: { s: PluginsState; a: BodyActions }) {
  const { detail, browse, installed, marketplaces, changed, offers, query, category, marketplace } = s;
  const plugin = detail ? browse?.plugins.find((p) => p.id === detail) : undefined;
  if (plugin) {
    return (
      <DetailView
        plugin={plugin}
        state={listingState(plugin, installedById(installed?.plugins ?? []), marketplaces ?? [], changed)}
        onBack={() => s.setDetail(null)}
        onInstall={() => void a.trust.openTrust("install", plugin.id, plugin.name, null)}
        onUpdate={() =>
          void a.trust.openTrust("update", plugin.id, plugin.name, installed?.plugins.find((p) => p.id?.toLowerCase() === plugin.id.toLowerCase())?.commit ?? null)
        }
      />
    );
  }
  return (
    <>
      <SuggestionsView offers={offers} onReview={a.review} onFind={a.find} onDismiss={a.market.dismiss} onMute={a.market.mute} />
      <BrowseView
        plugins={browse?.plugins ?? null}
        problems={browse?.problems ?? []}
        query={query}
        category={category}
        onCategory={s.setCategory}
        marketplace={marketplace}
        onMarketplace={s.setMarketplace}
        marketplaces={marketplaces ?? []}
        installed={installed?.plugins ?? []}
        changed={changed}
        onOpen={a.open}
        onAddMarketplace={() => s.setTab("marketplaces")}
      />
    </>
  );
}

/** Installed: the plugins, the skills awaiting approval, and the scope. */
function InstalledBody({ s, a, environmentName, server, only }: { s: PluginsState; a: BodyActions; environmentName: string | null; server: boolean; only?: "skills" | "trust" }) {
  const { installed, skills, query, scope, environment, busy, blocked, api } = s;
  return (
    <InstalledView
      only={only}
      result={installed}
      skills={skills}
      query={query}
      scope={scope}
      environmentName={environment ? (environmentName ?? "this environment") : null}
      onScope={a.inst.chooseScope}
      busy={busy}
      platformReason={server ? "Plugin approval is unavailable on a server." : blocked ?? platformReason(navigator.userAgent)}
      server={server}
      onToggle={(p, enabled) => void a.inst.toggle(p, enabled)}
      onApprove={(p) => {
        const source = approvalSource(p);
        void a.trust.openTrust("approve", source.name, p.name, null, source.folder);
      }}
      onApproveSkill={(skill) => void a.trust.openTrust("approve", folderName(skill.dir), skill.name, null, true, "skill")}
      onUpdate={(p) => void a.trust.openTrust("update", p.id!, p.name, p.commit)}
      onUninstall={(p, deleteSecrets) => void a.inst.uninstall(p, deleteSecrets)}
      onSetSecret={(p, variable, value) => a.inst.withSecret(p, () => api!.setSecret(p.name, variable, value), `Saved ${plain(variable)} for ${plain(p.name)}.`)}
      onDeleteSecret={(p, variable) => a.inst.withSecret(p, () => api!.deleteSecret(p.name, variable), `Deleted the saved ${plain(variable)} for ${plain(p.name)}.`)}
      onBrowse={() => s.setTab("browse")}
    />
  );
}

/** What the open tab shows (the trust view and a connection-less notice come first). */
export function PluginsBody({ s, a, connected, environmentName, server, only }: { s: PluginsState; a: BodyActions; connected: boolean; environmentName: string | null; server: boolean; /** The Skills and Trust tabs: the installed view cut to them. */ only?: "skills" | "trust" }) {
  const { trust, tab, busy, marketplaces, draft } = s;
  if (!connected) return <EmptyState icon={Puzzle} title="Not connected" body="Connect to Imperium Core to manage plugins." />;
  if (trust && (!server || trust.action !== "approve")) return <TrustBody s={s} a={a} trust={trust} server={server} />;
  if (tab === "browse") return <BrowseBody s={s} a={a} />;
  if (tab === "marketplaces") {
    return (
      <MarketplacesView
        marketplaces={marketplaces}
        busy={busy}
        draft={draft}
        onDraft={s.setDraft}
        onAdd={() => void a.market.add()}
        onRefresh={(name) => void a.market.refresh(name)}
        onRemove={(name) => void a.market.remove(name)}
        onTurnOn={(m) => void a.market.turnOn(m)}
        notes={s.notes}
      />
    );
  }
  return <InstalledBody s={s} a={a} environmentName={environmentName} server={server} only={only} />;
}
