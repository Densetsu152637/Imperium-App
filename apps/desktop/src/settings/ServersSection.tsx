import { useEffect, useState, type FormEvent } from "react";
import { Badge, Notice } from "@imperium/ui";
import type { Status } from "../shared/ConnectionBanner";
import { Row } from "../components/SettingsRow";
import { serverProfiles, testServer, type SavedServer, type ServerProfile, type ServerTarget } from "../daemon/remoteConnection";

type Props = {
  selected: string | null;
  status?: Status;
  onSelect: (name: string | null) => Promise<void>;
};

const detail = ({ target }: ServerProfile) => target.kind === "tls" ? target.url : `${target.destination} · ${target.folder}`;

/** Where a saved server is and, for TLS, the command that stores its credential on this computer. */
const describe = (profile: SavedServer) =>
  profile.credential ? (
    <>
      {detail(profile)}
      <br />
      To store its credential, run <code>imperium secret set {profile.credential}</code> in a local terminal and enter the token at the
      prompt.
    </>
  ) : (
    detail(profile)
  );

export function ServersSection({ selected, status, onSelect }: Props) {
  const [catalog, setCatalog] = useState<Awaited<ReturnType<typeof serverProfiles>> | null>(null);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState<{ text: string; error: boolean } | null>(null);
  useEffect(() => {
    let live = true;
    void serverProfiles({ action: "list" }).then(
      (value) => { if (live) setCatalog(value); },
      (error: unknown) => { if (live) setFeedback({ text: String(error), error: true }); },
    );
    return () => { live = false; };
  }, []);
  const run = async (operation: () => Promise<void>) => {
    setBusy(true);
    setFeedback(null);
    try {
      await operation();
    } catch (error) {
      setFeedback({ text: error instanceof Error ? error.message : String(error), error: true });
    } finally {
      setBusy(false);
    }
  };
  return (
    <section aria-label="Servers">
      <p className="muted">For people who run Imperium themselves: with a daemon of your own on another computer. You need nothing here to use your devices through Imperium Cloud.</p>
      {selected && status?.kind === "failed" && <Notice tone="danger">{status.message}</Notice>}
      {selected && status?.kind === "connecting" && <p role="status">Connecting to {selected}…</p>}
      {feedback && <Notice tone={feedback.error ? "danger" : "info"}>{feedback.text}</Notice>}
      {!catalog && !feedback && <p role="status">Loading saved servers…</p>}
      {status?.kind === "connected" && status.client.daemon?.server === true && (
        <Notice tone="info" title="Server isolation">
          With the server package's default isolation, agent commands cannot read Docker secrets, daemon data,
          local endpoint file or SSH and Git credential files.
        </Notice>
      )}
      <Row label="Local daemon" description="Connect to Imperium Core on this computer.">
        <button type="button" disabled={busy || !selected} onClick={() => void run(() => onSelect(null))}>Use local daemon</button>
      </Row>
      {catalog?.profiles.map((profile) => (
        <Row key={profile.name} label={profile.name} description={describe(profile)} badge={selected === profile.name && <Badge>Selected</Badge>}>
          <div className="connection-form">
            <button type="button" aria-label={`Test ${profile.name}`} disabled={busy} onClick={() => void run(async () => {
              const result = await testServer(profile.name);
              setFeedback({ text: `Authenticated to ${profile.name}. ${result.server ? "Server mode." : "Desktop mode."}`, error: false });
            })}>Test</button>
            <button type="button" aria-label={`Connect to ${profile.name}`} disabled={busy} onClick={() => void run(() => onSelect(profile.name))}>Connect</button>
            <button type="button" aria-label={`Remove ${profile.name}`} disabled={busy} onClick={() => void run(async () => {
              setCatalog(await serverProfiles({ action: "remove", name: profile.name }));
              if (selected === profile.name) await onSelect(null);
            })}>Remove</button>
          </div>
        </Row>
      ))}
      {catalog && (
        <AddServer ssh={catalog.ssh} busy={busy} onAdd={(profile) =>
          run(async () => { setCatalog(await serverProfiles({ action: "add", profile })); })
        } />
      )}
    </section>
  );
}

function AddServer({ ssh, busy, onAdd }: { ssh: boolean; busy: boolean; onAdd: (profile: ServerProfile) => Promise<void> }) {
  const [name, setName] = useState("");
  const [kind, setKind] = useState<ServerTarget["kind"]>("tls");
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const field = (key: string) => String(data.get(key) ?? "").trim();
    const target: ServerTarget =
      kind === "tls" ? { kind, url: field("url"), pin: field("pin") } : { kind, destination: field("destination"), folder: field("folder") };
    void onAdd({ name, target });
  };
  return (
    <form onSubmit={submit}>
      <Row label={<label htmlFor="server-profile-name">Server name</label>}>
        <input className="field" id="server-profile-name" value={name} onChange={(event) => setName(event.target.value)}
          pattern="[a-z0-9][a-z0-9_\-]{0,39}" maxLength={40} required />
      </Row>
      <Row label={<label htmlFor="server-profile-kind">Connection type</label>}>
        <select className="field" id="server-profile-kind" value={kind} onChange={(event) => setKind(event.target.value === "ssh" ? "ssh" : "tls")}>
          <option value="tls">Pinned TLS</option>
          {ssh && <option value="ssh">SSH socket</option>}
        </select>
      </Row>
      {kind === "tls" ? (
        <>
          <Row label={<label htmlFor="server-profile-url">Server URL</label>}>
            <input className="field" id="server-profile-url" name="url" placeholder="wss://server.example:8443" required />
          </Row>
          <Row label={<label htmlFor="server-profile-pin">Server key pin</label>} description="Copy the pin from imperium server info.">
            <input className="field" id="server-profile-pin" name="pin" placeholder="sha256/…" required />
          </Row>
          <Row
            label="Server credential"
            description="After you add the server, its row shows the command that stores the token on this computer. The token belongs to this address and key pin: a server with another address or pin needs its own."
          />
        </>
      ) : (
        <>
          <Row label={<label htmlFor="server-ssh-destination">SSH destination</label>} description="Use an existing known host and SSH agent.">
            <input className="field" id="server-ssh-destination" name="destination" placeholder="user@server" required />
          </Row>
          <Row label={<label htmlFor="server-ssh-folder">Host socket folder</label>}>
            <input className="field" id="server-ssh-folder" name="folder" placeholder="/srv/imperium/run" required />
          </Row>
        </>
      )}
      <button className="primary" type="submit" disabled={busy}>Add server</button>
    </form>
  );
}
