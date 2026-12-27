import { Field, Notice } from "@imperium/ui";
import { checkPermissions, Format, requestPermissions, scan } from "@tauri-apps/plugin-barcode-scanner";
import { useState, type FormEvent } from "react";

import { describe } from "./bridge/errors.ts";

/**
 * What the user entered to pair a computer, exactly as typed. The native side parses and checks
 * it (`src-tauri/src/pairing.rs`): the page decides nothing about what the phone trusts.
 */
export type PairingEntry =
  | { readonly kind: "link"; readonly uri: string }
  | {
      readonly kind: "manual";
      readonly address: string;
      /** The SHA-256 of the computer's key. Manual entry always pins one. */
      readonly key: string;
      readonly code: string;
    };

interface PairingFormProps {
  /** Pairs with the computer. A rejection's message is shown to the user, so it holds no code. */
  readonly onPair: (entry: PairingEntry, device: string) => Promise<void>;
}

const ONE_TIME_FIELD = {
  autoCapitalize: "none",
  autoComplete: "off",
  autoCorrect: "off",
  spellCheck: false,
  required: true,
} as const;

/** Pairs a computer from the link or the details `imperium phone pair --qr` shows. */
export function PairingForm({ onPair }: PairingFormProps) {
  const [manual, setManual] = useState(false);
  const [uri, setUri] = useState("");
  const [address, setAddress] = useState("");
  const [key, setKey] = useState("");
  const [code, setCode] = useState("");
  const [device, setDevice] = useState("Phone");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  // The scanned link holds the pairing secret: it goes straight to the native side and is never
  // kept in the page's state or shown.
  const scanCode = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      let camera = await checkPermissions();
      if (camera !== "granted") camera = await requestPermissions();
      if (camera !== "granted") {
        setError("The camera is not allowed. Paste the link instead.");
        return;
      }
      const { content } = await scan({ formats: [Format.QRCode] });
      await onPair({ kind: "link", uri: content.trim() }, device.trim() || "Phone");
    } catch (reason) {
      setError(describe(reason));
    } finally {
      setBusy(false);
    }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    const entry: PairingEntry = manual
      ? { kind: "manual", address: address.trim(), key: key.trim(), code: code.trim() }
      : { kind: "link", uri: uri.trim() };
    try {
      await onPair(entry, device.trim() || "Phone");
      // The code works once: nothing that holds it stays on the page.
      setUri("");
      setCode("");
    } catch (reason) {
      setError(describe(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="stack" onSubmit={(event) => void submit(event)} aria-busy={busy}>
      <p>
        On the computer, run <code>imperium phone pair --qr</code>.
      </p>
      {manual ? (
        <>
          <Field label="Address">
            <input {...ONE_TIME_FIELD} value={address} onChange={(event) => setAddress(event.target.value)} inputMode="url" />
          </Field>
          <Field label="Key">
            <input {...ONE_TIME_FIELD} value={key} onChange={(event) => setKey(event.target.value)} />
          </Field>
          <Field label="Code">
            <input {...ONE_TIME_FIELD} value={code} onChange={(event) => setCode(event.target.value)} />
          </Field>
        </>
      ) : (
        <Field label="Pairing link">
          <input {...ONE_TIME_FIELD} value={uri} onChange={(event) => setUri(event.target.value)} />
        </Field>
      )}
      <Field label="This phone's name" hint="The computer lists the phone under this name.">
        <input value={device} onChange={(event) => setDevice(event.target.value)} maxLength={60} autoComplete="off" />
      </Field>
      {error !== null && <Notice tone="danger">{error}</Notice>}
      <div className="actions">
        <button type="submit" className="primary" disabled={busy}>
          {busy ? "Pairing" : "Pair"}
        </button>
        <button type="button" className="ghost" disabled={busy} onClick={() => void scanCode()}>
          Scan the QR code
        </button>
        <button type="button" className="ghost" disabled={busy} onClick={() => setManual(!manual)}>
          {manual ? "Paste a link instead" : "Enter the details instead"}
        </button>
      </div>
    </form>
  );
}
