// Brings one site's cookies from the user's own browser into this session's browser (the Browser
// panel's Cookies menu). The user picks a source profile, looks at a site, sees what would be
// imported and where, and only then confirms: looking reads counts, never a value, and the
// import names the preview the daemon made, so what was confirmed is what is imported. Where the
// source browser seals cookies to itself the dialog says so before the import.

import { type FormEvent, useEffect, useState } from "react";

import { Notice } from "@imperium/ui";
import { Dialog } from "../components/Dialog.tsx";
import {
  type CookieImported,
  type CookiePreview,
  type CookieSource,
  type CookieSources,
  type Invoke,
  cookieSources,
  importCookies,
  sealedWords,
  skippedLines,
  skippedTotal,
  targetWords,
} from "../sessions/browserTakeover.ts";
import { message } from "../shared/plainText.ts";

export type CookieImportViewProps = {
  /** Undefined until the list arrives. */
  sources?: CookieSources;
  source: string;
  site: string;
  preview?: CookiePreview;
  own: boolean;
  done?: CookieImported;
  busy: boolean;
  error: string | null;
  onSource: (id: string) => void;
  onSite: (site: string) => void;
  onOwn: (own: boolean) => void;
  onLook: () => void;
  onImport: () => void;
  onClose: () => void;
};

const label = (source: CookieSource) => `${source.browser}: ${source.name}`;

/** The dialog as it is drawn, with no state of its own. */
export function CookieImportView(props: CookieImportViewProps) {
  const { sources, source, site, preview, own, done, busy, error } = props;
  const off = sources?.target === "off";
  const browser = sources?.sources.find((one) => one.id === preview?.source)?.browser ?? "That browser";
  const sealed = preview ? sealedWords(browser, preview) : null;
  const left = preview ? skippedTotal(preview.skipped) : 0;
  const target = preview && own ? "per_session" : (preview?.target ?? sources?.target);
  const look = (event: FormEvent) => {
    event.preventDefault();
    props.onLook();
  };
  return (
    <Dialog
      label="Import cookies"
      className="cookie-import"
      title="Sign in with cookies from your browser"
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      onClose={props.onClose}
      footer={
        <>
          <button onClick={props.onClose}>{done ? "Done" : "Cancel"}</button>
          {preview && !done && preview.count > 0 && !off && (
            <button onClick={props.onImport} disabled={busy}>
              {busy ? "Importing…" : `Import ${preview.count} cookie${preview.count === 1 ? "" : "s"}`}
            </button>
          )}
        </>
      }
    >
      {done ? (
        <p role="status">
          Imported {done.imported} cookie{done.imported === 1 ? "" : "s"} for {done.site}. {skippedTotal(done.skipped)} left out.
        </p>
      ) : !sources ? (
        <p role="status">{error ? "The browsers could not be listed." : "Looking for browsers…"}</p>
      ) : off ? (
        <p>{targetWords("off")}</p>
      ) : sources.sources.length === 0 ? (
        <p>No Chrome, Chromium, Edge, Brave or Firefox profile with cookies was found on this computer.</p>
      ) : (
        <>
          <form onSubmit={look}>
            <fieldset>
              <legend>Browser and profile</legend>
              {sources.sources.map((one) => (
                <label key={one.id}>
                  <input type="radio" name="cookie-source" value={one.id} checked={source === one.id} disabled={busy} onChange={() => props.onSource(one.id)} />
                  {label(one)}
                </label>
              ))}
            </fieldset>
            <label>
              Site
              <input className="field" type="text" value={site} placeholder="example.com" spellCheck={false} disabled={busy} onChange={(event) => props.onSite(event.currentTarget.value)} />
            </label>
            <button type="submit" disabled={busy || !source || !site.trim()}>
              Look
            </button>
          </form>
          {preview && (
            <div role="status">
              <dl>
                <dt>Site</dt>
                <dd>{preview.site}</dd>
                <dt>Cookies to import</dt>
                <dd>{preview.count}</dd>
                <dt>Left out</dt>
                <dd>{left}</dd>
                <dt>Goes to</dt>
                <dd>{targetWords(target ?? "shared")}</dd>
              </dl>
              {left > 0 && (
                <ul>
                  {skippedLines(preview.skipped).map((line) => (
                    <li key={line}>{line}</li>
                  ))}
                </ul>
              )}
              {sealed && <Notice tone="warn">{sealed}</Notice>}
              {preview.count === 0 && !sealed && <p>There is nothing to import for {preview.site} from this profile.</p>}
            </div>
          )}
          {preview && preview.target === "shared" && preview.count > 0 && (
            <label>
              <input type="checkbox" checked={own} onChange={(event) => props.onOwn(event.currentTarget.checked)} />
              Use this session's own profile instead (the pages it has open close)
            </label>
          )}
        </>
      )}
    </Dialog>
  );
}

export function CookieImportDialog({
  sessionId,
  invoke,
  site: initialSite,
  onImported,
  onClose,
}: {
  sessionId: string;
  invoke: Invoke;
  /** The site of the page on screen, to start from. */
  site: string;
  onImported: () => void;
  onClose: () => void;
}) {
  const [sources, setSources] = useState<CookieSources | undefined>();
  const [source, setSource] = useState("");
  const [site, setSite] = useState(initialSite);
  const [preview, setPreview] = useState<CookiePreview | undefined>();
  const [own, setOwn] = useState(false);
  const [done, setDone] = useState<CookieImported | undefined>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // Listed once, when the dialog opens.
  useEffect(() => {
    let open = true;
    cookieSources(invoke, sessionId).then(
      (found) => open && setSources(found),
      (failure) => open && setError(message(failure)),
    );
    return () => {
      open = false;
    };
  }, [invoke, sessionId]);

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  // Another source or site is another preview: the old one is no longer what would be imported.
  const forget = () => {
    setPreview(undefined);
    setOwn(false);
  };

  return (
    <CookieImportView
      sources={sources}
      source={source}
      site={site}
      preview={preview}
      own={own}
      done={done}
      busy={busy}
      error={error}
      onSource={(id) => {
        setSource(id);
        forget();
      }}
      onSite={(next) => {
        setSite(next);
        forget();
      }}
      onOwn={setOwn}
      onLook={() =>
        void run(async () => {
          forget();
          setPreview((await cookieSources(invoke, sessionId, { site: site.trim(), source })).preview);
        })
      }
      onImport={() => {
        if (!preview) return;
        void run(async () => {
          try {
            setDone(await importCookies(invoke, sessionId, preview, own));
            onImported();
          } catch (failure) {
            // A preview confirms one import: look again after a refusal.
            forget();
            throw failure;
          }
        });
      }}
      onClose={onClose}
    />
  );
}
