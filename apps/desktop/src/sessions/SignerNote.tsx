// Who signed an imported session's bundle, and the user's name for that key. Signer names are the
// user's own call, so both calls are made as the user; a server refuses them.

import { useEffect, useState } from "react";

import type { SigningPinsResult } from "@imperium/protocol";

import { userCaller } from "../daemon/userCall";
import { fingerprint, pinnedName, SIGNATURE_WARNING } from "./signer";

export function SignerNote({ signer }: { signer: string }) {
  const [of, setOf] = useState("");
  const [pinned, setPinned] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const failed = (reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason));
  const load = async (key: string) => {
    const found = pinnedName(await userCaller.call<SigningPinsResult>("signing.pins", {}), key);
    setPinned(found);
    setName(found ?? "");
  };
  useEffect(() => {
    setOf("");
    setPinned(null);
    setError(null);
    fingerprint(signer)
      .then((key) => {
        setOf(key);
        return load(key);
      })
      .catch(failed);
  }, [signer]); // eslint-disable-line react-hooks/exhaustive-deps

  const pin = () => {
    setError(null);
    userCaller
      .call("signing.pin", { fingerprint: of, name: name.trim() })
      .then(() => load(of))
      .catch(failed);
  };
  return (
    <span>
      Imported, signed by {pinned ?? "a key you have not named"} (fingerprint <code>{of}</code>): {SIGNATURE_WARNING}. It is read-only.
      <label>
        {" "}
        Name this signer <input value={name} maxLength={100} onChange={(event) => setName(event.target.value)} />
      </label>
      <button type="button" className="ghost" disabled={!of || name.trim() === (pinned ?? "")} onClick={pin}>
        {pinned && !name.trim() ? "Remove name" : "Pin name"}
      </button>
      {error && <span> {error}</span>}
    </span>
  );
}
