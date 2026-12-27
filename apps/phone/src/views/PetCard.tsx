// The computer's pet: what `pet.list` and then `pet.state` say, drawn from strips fetched once per
// animation and kept per computer. A tap pats it.

import { draw, frameForState, StripCache, type Strip } from "@imperium/pet-view";
import type { PetListResult, PetStateInfo } from "@imperium/protocol";
import { LoadingState, Notice } from "@imperium/ui";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState, type Ref } from "react";

import { describe } from "../bridge/errors.ts";
import type { Native } from "../bridge/native.ts";

type Call = (method: string, params: unknown) => Promise<unknown>;

const SCALE = 2;
const caches = new Map<string, StripCache<Promise<string>>>();

/** The strips of one computer, never shared with another. */
export function cacheFor(computer: string): StripCache<Promise<string>> {
  let cache = caches.get(computer);
  if (!cache) caches.set(computer, (cache = new StripCache(16)));
  return cache;
}

/** The strip as a `data:` URL, asked for once per pet and animation. */
export function loadStrip(cache: StripCache<Promise<string>>, call: Call, petId: string, animation: string): Promise<string> {
  let strip = cache.get(petId, animation);
  if (!strip) {
    strip = call("pet.strip", { pet_id: petId, animation }).then((result) => `data:image/png;base64,${(result as { png_base64: string }).png_base64}`);
    cache.set(petId, animation, strip);
  }
  return strip;
}

/** Pats the pet. `false`: this pairing may not, so the control goes away. */
export async function pat(call: Call): Promise<boolean> {
  try {
    await call("pet.interact", { kind: "pat" });
    return true;
  } catch (reason) {
    const refused = (reason as { code?: number }).code === -32005 || /not allowed for this device/.test(describe(reason));
    if (refused) return false;
    throw reason;
  }
}

export function PetView({
  state,
  connected,
  refused,
  onPat,
  canvas,
}: {
  state: PetStateInfo;
  connected: boolean;
  refused: boolean;
  onPat: () => void;
  canvas?: Ref<HTMLCanvasElement>;
}) {
  return (
    <section className="card pet-card" aria-label={`Pet ${state.pet_id}`}>
      <canvas ref={canvas} role="img" aria-label={`${state.pet_id}: ${state.animation}`} />
      <span>{connected ? state.animation : "Not connected"}</span>
      {!refused && (
        <button type="button" className="pet-pat" disabled={!connected} onClick={onPat}>
          Pat
        </button>
      )}
    </section>
  );
}

export function PetCard({ computer, connected, native }: { computer: string; connected: boolean; native: Pick<Native, "call" | "subscribe"> }) {
  const [state, setState] = useState<PetStateInfo | null | undefined>(undefined);
  const [failure, setFailure] = useState<string | null>(null);
  const [refused, setRefused] = useState(false);
  const receivedAt = useRef(0);
  const canvas = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const show = (next: PetStateInfo | null) => {
      receivedAt.current = Date.now();
      setState(next);
    };
    const stop = native.subscribe(
      (event) => {
        if (event.type === "notification" && event.computer === computer && event.method === "pet.state") show(event.params as PetStateInfo);
      },
      (error) => setFailure(error.message),
    );
    if (connected) {
      setFailure(null);
      native.call(computer, "pet.list", {}).then(
        (result) => {
          const list = result as PetListResult;
          show(list.selected === null ? null : list.state);
        },
        (reason: unknown) => setFailure(describe(reason)),
      );
    }
    return stop;
  }, [computer, connected, native]);

  const shown = state && !state.hidden ? state : null;
  useEffect(() => {
    if (!shown) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const call: Call = (method, params) => native.call(computer, method, params);
    loadStrip(cacheFor(computer), call, shown.pet_id, shown.animation).then(
      (url) => {
        const image = new Image();
        image.onload = () => {
          const element = canvas.current;
          const context = element?.getContext("2d");
          if (!live || !element || !context) return;
          const strip: Strip<CanvasImageSource> = { image, width: image.width, height: image.height, frames: shown.frames };
          element.width = Math.floor(image.width / Math.max(1, shown.frames)) * SCALE;
          element.height = image.height * SCALE;
          // Offline and reduced motion hold the first frame.
          const still = !connected || matchMedia("(prefers-reduced-motion: reduce)").matches;
          const tick = () => {
            const position = frameForState(shown, receivedAt.current, Date.now());
            draw(context, strip, still ? 0 : position.index, SCALE);
            if (!still && live) timer = setTimeout(tick, 80);
          };
          tick();
          reportShown(shown.animation, element.parentElement?.querySelector("button"));
        };
        image.src = url;
      },
      (reason: unknown) => setFailure(describe(reason)),
    );
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [shown, computer, connected, native]);

  if (failure !== null) return <Notice tone="danger">{failure}</Notice>;
  if (state === undefined) return connected ? <LoadingState label="Loading the pet…" /> : null;
  if (!shown) return null;
  const onPat = () => {
    pat((method, params) => native.call(computer, method, params)).then(
      (allowed) => setRefused(!allowed),
      (reason: unknown) => setFailure(describe(reason)),
    );
  };
  return <PetView state={shown} connected={connected} refused={refused} onPat={onPat} canvas={canvas} />;
}

/** For the Android end-to-end job: only a test build has this command. */
function reportShown(animation: string, button: Element | null | undefined) {
  if (animation !== "celebrating" || !button) return;
  const { left, top, width, height } = button.getBoundingClientRect();
  const px = (value: number) => Math.round(value * devicePixelRatio);
  invoke("e2e_pet_shown", { bounds: [px(left), px(top), px(width), px(height)] }).catch(() => undefined);
}
