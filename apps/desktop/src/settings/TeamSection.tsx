// The Team section: join a team repository, review what it proposes, turn its rules off, publish
// your own settings and move settings between computers. All of it is the user's own call, so it
// goes on the app's own connection; a refusal shows its reason and changes nothing.

import { useCallback, useEffect, useState } from "react";
import { Notice } from "@imperium/ui";
import type { ConfigExportResult, ConfigProposalsResult, TeamPushResult, TeamStatusResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { userCaller, wideningCaller } from "../daemon/userCall";
import { getLayout, updateLayout } from "../layout/state";
import { Row } from "../components/SettingsRow";
import type { AppSettings } from "./settings";
import { TeamProposals } from "./TeamProposals";
import { acceptedTemplates, allBound, decide, desktopPersonal, importSettings, previewPush, remoteMoved } from "./teamTransfer";

export function TeamSection({ client, settings, onChange }: { client: DaemonClient; settings: AppSettings; onChange: (settings: AppSettings) => void }) {
  const [status, setStatus] = useState<TeamStatusResult | null>(null);
  const [proposals, setProposals] = useState<ConfigProposalsResult["proposals"]>([]);
  const [error, setError] = useState<string | null>(null);
  const [notices, setNotices] = useState<string[]>([]);
  const [url, setUrl] = useState("");
  const [message, setMessage] = useState("");
  const [preview, setPreview] = useState<TeamPushResult | null>(null);
  const [file, setFile] = useState("");
  const [folders, setFolders] = useState<Record<string, Record<string, string>>>({});

  const load = useCallback(async () => {
    setStatus(await userCaller.call<TeamStatusResult>("team.status", {}));
    setProposals((await userCaller.call<ConfigProposalsResult>("config.proposals", {})).proposals);
  }, []);
  const run = (action: () => Promise<unknown>) => {
    setError(null);
    setNotices([]);
    void action()
      .then(load)
      .catch((reason: unknown) => setError(String(reason)));
  };
  useEffect(() => {
    load().catch((reason: unknown) => setError(String(reason)));
  }, [load]);

  const publish = async () => {
    await userCaller.call("team.push", { message, dry_run: false });
    setPreview(null);
    setNotices(["Published."]);
  };

  return (
    <>
      {error && (
        <Notice
          tone="danger"
          action={remoteMoved(error) ? <button onClick={() => run(async () => { await userCaller.call("team.pull", {}); setPreview(await previewPush(userCaller, message)); })}>Pull and retry</button> : undefined}
        >
          {error}
        </Notice>
      )}
      {notices.map((notice, at) => (
        <Notice key={at}>{notice}</Notice>
      ))}
      {status && !status.joined && (
        <Row label="Join a team" description="The address of a team's Git repository. What only narrows applies at once; everything else waits below until you accept it.">
          <input aria-label="Team repository address" value={url} onChange={(event) => setUrl(event.target.value)} />
          <button disabled={!url.trim()} onClick={() => run(() => userCaller.call("team.join", { url: url.trim() }))}>Join</button>
        </Row>
      )}
      {status?.joined && (
        <>
          <Row label={status.name ?? "Team"} description={`${status.url ?? ""} at commit ${status.commit ?? ""}`}>
            <button onClick={() => run(() => userCaller.call("team.pull", {}))}>Pull</button>
            <button onClick={() => run(() => userCaller.call("team.leave", {}))}>Leave</button>
          </Row>
          {status.notices.map((notice, at) => (
            <Notice key={at}>{notice}</Notice>
          ))}
          {status.rules.length > 0 && <h3>Team rules</h3>}
          {status.rules.map((rule, at) => (
            <Row key={at} label={`${rule.action} ${rule.tool}(${rule.pattern})`} description={rule.ignored ? "Ignored on this computer." : rule.accepted ? "In force." : "Not accepted."}>
              <button onClick={() => run(() => userCaller.call("team.ignore", { spelling: rule.spelling, tool: rule.tool, pattern: rule.pattern, action: rule.action, ignored: !rule.ignored }))}>
                {rule.ignored ? "Use again" : "Ignore"}
              </button>
            </Row>
          ))}
          <Row label="Publish to the team" description="Your models, endpoints, budgets and permission rules. You see the difference before anything is sent.">
            <input aria-label="Commit message" value={message} onChange={(event) => { setMessage(event.target.value); setPreview(null); }} />
            <button disabled={!message.trim()} onClick={() => run(async () => setPreview(await previewPush(userCaller, message)))}>Preview</button>
            <button disabled={!preview?.diff} onClick={() => run(publish)}>Publish</button>
          </Row>
          {preview && <pre>{preview.diff || "Nothing to publish."}</pre>}
        </>
      )}
      <h3>Proposals</h3>
      <TeamProposals proposals={proposals} onDecide={(id, accept) => run(() => decide(userCaller, id, accept))} />
      {status?.joined &&
        acceptedTemplates(proposals).map(({ name, slots }) => (
          <Row key={name} label={`Template ${name}`} description="Give every folder it asks for to make an environment on this computer.">
            {slots.map((slot) => (
              <input
                key={slot}
                aria-label={`Folder for ${slot}`}
                placeholder={slot}
                value={folders[name]?.[slot] ?? ""}
                onChange={(event) => setFolders((all) => ({ ...all, [name]: { ...all[name], [slot]: event.target.value } }))}
              />
            ))}
            <button disabled={!allBound(slots, folders[name] ?? {})} onClick={() => run(() => userCaller.call("team.bind", { template: name, folders: folders[name] ?? {} }))}>
              Make environment
            </button>
          </Row>
        ))}
      <h3>Move settings</h3>
      <Row label="Export or import" description="A text with your settings and no secrets or paths. Paste one here to import it.">
        <button
          onClick={() =>
            run(async () => setFile((await wideningCaller(client).call<ConfigExportResult>("config.export", { desktop: desktopPersonal(settings, getLayout()) })).text))
          }
        >
          Export
        </button>
        <button
          disabled={!file.trim()}
          onClick={() => run(async () => setNotices(await importSettings(userCaller, file, { settings, layout: getLayout(), onSettings: onChange, onLayout: updateLayout })))}
        >
          Import
        </button>
      </Row>
      <textarea aria-label="Settings file" rows={8} value={file} onChange={(event) => setFile(event.target.value)} />
    </>
  );
}
