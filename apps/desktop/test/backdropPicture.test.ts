// The backdrop as one picture (src/app/backdrop): reading a computed gradient stack into layers,
// the ellipses and gradient lines they are drawn with, and the picture's size. That the picture
// looks as the gradients do is e2e/backdrop.spec.ts. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { isOpaque, parseBackdrop, splitTopLevel, type Layer } from "../src/app/backdrop/gradients.ts";
import { fullPainter, type PaintWorker } from "../src/app/backdrop/full.ts";
import { linearLine, paintBackdrop, radialEllipse, type BackdropContext } from "../src/app/backdrop/paint.ts";
import { fullSize, imageSize } from "../src/app/backdrop/picture.ts";
import { readTokens } from "./tokensSource.ts";

/** What a browser computes for a stack as the tokens write it: legacy colour syntax, `transparent` as clear black, the ground's alpha in place. */
const computed = (declared: string, backingAlpha = 1): string =>
  declared
    .replace(/\s+/g, " ")
    .replaceAll("var(--backing-alpha)", String(backingAlpha))
    .replace(/rgb\((\d+) (\d+) (\d+) \/ ([\d.]+)\)/g, (_, red: string, green: string, blue: string, alpha: string) =>
      Number(alpha) === 1 ? `rgb(${red}, ${green}, ${blue})` : `rgba(${red}, ${green}, ${blue}, ${alpha})`,
    )
    .replaceAll("transparent", "rgba(0, 0, 0, 0)")
    .trim();

const layersOf = (text: string): readonly Layer[] => {
  const parsed = parseBackdrop(text);
  assert.ok(parsed.ok, parsed.ok ? "" : parsed.reason);
  return parsed.layers;
};

test("a list splits at the commas outside brackets", () => {
  assert.deepEqual(splitTopLevel("a(1, 2) 3%, b(c(4, 5), 6) , d"), ["a(1, 2) 3%", "b(c(4, 5), 6)", "d"]);
});

test("a computed stack is read: sizes, centres and stops as fractions, and a clear stop takes the colour it fades to", () => {
  const layers = layersOf(
    "radial-gradient(55% 60% at 8% 0%, rgba(19, 44, 124, 0.95) 0%, rgba(0, 0, 0, 0) 70%), " +
      "radial-gradient(closest-side at 30% 62%, rgba(0, 0, 0, 0) 58%, rgba(19, 44, 124, 0.3) 68%, rgba(0, 0, 0, 0) 80%), " +
      "linear-gradient(160deg, rgb(4, 8, 23) 0%, rgb(2, 4, 12) 100%)",
  );
  assert.deepEqual(layers, [
    { kind: "radial", size: { kind: "fraction", x: 0.55, y: 0.6 }, centre: [0.08, 0], stops: [{ at: 0, colour: [19, 44, 124, 0.95] }, { at: 0.7, colour: [19, 44, 124, 0] }] },
    {
      kind: "radial",
      size: { kind: "closest-side" },
      centre: [0.3, 0.62],
      stops: [{ at: 0.58, colour: [19, 44, 124, 0] }, { at: 0.68, colour: [19, 44, 124, 0.3] }, { at: 0.8, colour: [19, 44, 124, 0] }],
    },
    { kind: "linear", degrees: 160, stops: [{ at: 0, colour: [4, 8, 23, 1] }, { at: 1, colour: [2, 4, 12, 1] }] },
  ]);
});

test("every backdrop of the tokens is a stack the picture can be drawn from, with an opaque and a thinned ground", () => {
  const stacks = [...readTokens().matchAll(/--backdrop:\s*([^;]+);/g)].map((match) => match[1] ?? "").filter((declared) => declared.trim() !== "none");
  // Fourteen colours, each with a dark and a light palette (blue's dark one is base.css's).
  assert.equal(stacks.length, 28);
  for (const declared of stacks) {
    for (const alpha of [1, 0.5]) {
      const layers = layersOf(computed(declared, alpha));
      assert.equal(layers.length, splitTopLevel(declared).length);
      assert.equal(layers.at(-1)?.stops[0]?.colour[3], alpha);
      // Only an opaque ground hides what is under the backdrop: a new picture is layered over the old one only then.
      assert.equal(isOpaque(layers), alpha === 1);
    }
  }
});

test("a form a canvas would draw differently is refused, so the stylesheet keeps painting it", () => {
  const refused = [
    "none",
    'url("backdrop.png")',
    "conic-gradient(rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)",
    "radial-gradient(circle at 50% 50%, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)",
    "radial-gradient(40px 40px at 50% 50%, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)",
    "linear-gradient(to right, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)",
    "linear-gradient(90deg, rgb(1, 2, 3), rgb(4, 5, 6))",
    "linear-gradient(90deg, rgb(1, 2, 3) 0%)",
    "linear-gradient(90deg, rgb(1, 2, 3) 60%, rgb(4, 5, 6) 40%)",
    "linear-gradient(90deg, rgb(1, 2, 3) 10px, rgb(4, 5, 6) 100%)",
    // CSS mixes these with the alpha multiplied in; a canvas does not.
    "linear-gradient(90deg, rgba(255, 0, 0, 0.9) 0%, rgba(0, 0, 255, 0.2) 100%)",
  ];
  for (const text of refused) assert.equal(parseBackdrop(text).ok, false, text);
  // A clear stop between two colours can take the colour of only one of them.
  assert.equal(parseBackdrop("linear-gradient(90deg, rgb(255, 0, 0) 0%, rgba(0, 0, 0, 0) 50%, rgb(0, 0, 255) 100%)").ok, false);
  assert.ok(parseBackdrop("linear-gradient(90deg, rgb(255, 0, 0) 0%, rgba(0, 0, 0, 0) 50%, rgba(255, 0, 0, 0.4) 100%)").ok);
  // The same colour at two alphas, or two colours at one alpha, mix alike either way.
  assert.ok(parseBackdrop("linear-gradient(90deg, rgba(255, 0, 0, 0.9) 0%, rgba(255, 0, 0, 0.2) 100%)").ok);
  assert.ok(parseBackdrop("linear-gradient(90deg, rgba(255, 0, 0, 0.5) 0%, rgba(0, 0, 255, 0.5) 100%)").ok);
});

test("an ellipse is sized by the box or by its nearest sides, and placed by fractions of the box", () => {
  const [sized, nearest] = layersOf(
    "radial-gradient(55% 60% at 8% 0%, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%), radial-gradient(closest-side at 30% 62%, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)",
  );
  assert.ok(sized?.kind === "radial" && nearest?.kind === "radial");
  assert.deepEqual(radialEllipse(sized, 1000, 500), { cx: 80, cy: 0, rx: 550, ry: 300 });
  assert.deepEqual(radialEllipse(nearest, 1000, 500), { cx: 300, cy: 310, rx: 300, ry: 190 });
});

test("a gradient line runs through the centre and ends level with the box's corners", () => {
  const near = (actual: object, expected: Record<string, number>) => {
    for (const [key, number] of Object.entries(expected)) assert.ok(Math.abs((actual as Record<string, number>)[key]! - number) < 1e-9, `${key}: ${JSON.stringify(actual)}`);
  };
  near(linearLine(0, 200, 100), { x0: 100, y0: 100, x1: 100, y1: 0 });
  near(linearLine(90, 200, 100), { x0: 0, y0: 50, x1: 200, y1: 50 });
  near(linearLine(180, 200, 100), { x0: 100, y0: 0, x1: 100, y1: 100 });
  // 45 degrees in a square: corner to corner.
  near(linearLine(45, 100, 100), { x0: 0, y0: 100, x1: 100, y1: 0 });
});

test("the layers are painted bottom first, each over the whole box", () => {
  const calls: string[] = [];
  const gradient = (kind: string) => ({ addColorStop: (at: number, colour: string) => calls.push(`${kind} stop ${at} ${colour}`) }) as CanvasGradient;
  const ctx: BackdropContext = {
    fillStyle: "",
    save: () => calls.push("save"),
    restore: () => calls.push("restore"),
    translate: (x, y) => calls.push(`translate ${x} ${y}`),
    scale: (x, y) => calls.push(`scale ${x} ${y}`),
    fillRect: (x, y, width, height) => calls.push(`fill ${x} ${y} ${width} ${height}`),
    createRadialGradient: (...circles) => (calls.push(`radial ${circles.join(" ")}`), gradient("radial")),
    createLinearGradient: (...line) => (calls.push(`linear ${line.map((number) => Number(number.toFixed(6))).join(" ")}`), gradient("linear")),
  };
  const layers = layersOf("radial-gradient(50% 50% at 50% 50%, rgba(9, 9, 9, 0.5) 0%, rgba(0, 0, 0, 0) 100%), linear-gradient(90deg, rgb(1, 2, 3) 0%, rgb(4, 5, 6) 100%)");
  paintBackdrop(ctx, layers, 200, 100);
  assert.deepEqual(calls, [
    "linear 0 50 200 50",
    "linear stop 0 rgba(1, 2, 3, 1)",
    "linear stop 1 rgba(4, 5, 6, 1)",
    "fill 0 0 200 100",
    "save",
    "translate 100 50",
    "scale 100 50",
    "radial 0 0 0 0 0 1",
    "radial stop 0 rgba(9, 9, 9, 0.5)",
    "radial stop 1 rgba(9, 9, 9, 0)",
    "fill -1 -1 2 2",
    "restore",
  ]);
});

test("the full picture has a pixel for each device pixel of the window, whatever its size and the screen's density", () => {
  assert.deepEqual(fullSize(1440, 900, 1), { width: 1440, height: 900 });
  assert.deepEqual(fullSize(1440, 900, 2), { width: 2880, height: 1800 });
  assert.deepEqual(fullSize(1024.5, 700.25, 1.5), { width: 1537, height: 1050 });
  assert.deepEqual(fullSize(3840, 2160, 2), { width: 7680, height: 4320 });
  assert.deepEqual(fullSize(1717, 933, 1.25), { width: 2146, height: 1166 });
});

test("the small picture has the window's shape and few pixels: never more than one per CSS pixel, nor than the cap", () => {
  const roomy = 100_000_000;
  assert.deepEqual(imageSize(1440, 900, 1, roomy), { width: 1440, height: 900 });
  // A denser screen gets no more pixels, and a zoomed-out one fewer.
  assert.deepEqual(imageSize(1440, 900, 2, roomy), { width: 1440, height: 900 });
  assert.deepEqual(imageSize(1440, 900, 0.5, roomy), { width: 720, height: 450 });
  assert.deepEqual(imageSize(0, 900, 2, roomy), { width: 0, height: 900 });
  // Past the cap the shape is kept and the pixels are fewer.
  assert.deepEqual(imageSize(4000, 2000, 2, 2_000_000), { width: 2000, height: 1000 });
  // The cap in use: every ordinary window is past it.
  for (const [width, height] of [[1440, 900], [2560, 1440], [560, 800]] as const) {
    const size = imageSize(width, height, 1);
    assert.ok(size.width * size.height <= 640 * 360 * 1.01 && size.width * size.height > 640 * 360 * 0.98, `${width} by ${height}`);
    assert.ok(Math.abs(size.width / size.height - width / height) < 0.01, `${width} by ${height}`);
  }
});

/** A worker that records what it is sent and lets the test answer, fail or see it ended. */
function fakeWorkers() {
  const made: { posted: { id: number }[]; ended: boolean; emit: (type: string, event: object) => void }[] = [];
  const start = (): PaintWorker => {
    const listeners = new Map<string, (event: never) => void>();
    const worker = { posted: [] as { id: number }[], ended: false, emit: (type: string, event: object) => listeners.get(type)?.(event as never) };
    made.push(worker);
    return {
      postMessage: (message: { id: number }) => void worker.posted.push(message),
      terminate: () => {
        worker.ended = true;
      },
      addEventListener: (type: string, listener: (event: never) => void) => void listeners.set(type, listener),
    } as PaintWorker;
  };
  return { made, start };
}

const CAN_PAINT = { Worker: function () {}, OffscreenCanvas: function () {} } as unknown as Parameters<typeof fullPainter>[0];
const SIZE = { width: 4, height: 2 };

test("an engine without workers or a canvas for them has no full painter", () => {
  const { start } = fakeWorkers();
  assert.equal(fullPainter({ Worker: undefined, OffscreenCanvas: undefined } as unknown as Parameters<typeof fullPainter>[0], start), null);
  assert.equal(fullPainter({ ...CAN_PAINT, OffscreenCanvas: undefined } as unknown as Parameters<typeof fullPainter>[0], start), null);
});

test("only the latest full picture is drawn: a newer request ends the worker drawing an older one, and a stale answer is dropped", async () => {
  const { made, start } = fakeWorkers();
  const painter = fullPainter(CAN_PAINT, start);
  assert.ok(painter);
  const first = painter.draw([], SIZE);
  await Promise.resolve();
  assert.deepEqual(made.map((worker) => worker.posted.length), [1]);
  const second = painter.draw([], SIZE);
  assert.deepEqual(await first, { ok: false, reason: "superseded" });
  await Promise.resolve();
  assert.deepEqual(made.map((worker) => [worker.ended, worker.posted.length]), [[true, 1], [false, 1]]);
  // The ended worker's answer, and an answer to a request that is no longer open, change nothing.
  made[0]!.emit("message", { data: { id: made[1]!.posted[0]!.id, drawn: { ok: true, url: "data:old" } } });
  made[1]!.emit("message", { data: { id: made[0]!.posted[0]!.id, drawn: { ok: true, url: "data:stale" } } });
  made[1]!.emit("message", { data: { id: made[1]!.posted[0]!.id, drawn: { ok: true, url: "data:new" } } });
  assert.deepEqual(await second, { ok: true, url: "data:new" });
  // With nothing open the same worker draws the next picture.
  const third = painter.draw([], SIZE);
  await Promise.resolve();
  assert.equal(made.length, 2);
  made[1]!.emit("message", { data: { id: made[1]!.posted[1]!.id, drawn: { ok: true, url: "data:third" } } });
  assert.deepEqual(await third, { ok: true, url: "data:third" });
});

test("a worker that fails answers its request with the reason, and the next request gets a new worker", async () => {
  const { made, start } = fakeWorkers();
  const painter = fullPainter(CAN_PAINT, start);
  assert.ok(painter);
  const failed = painter.draw([], SIZE);
  await Promise.resolve();
  made[0]!.emit("error", { message: "out of memory" });
  assert.deepEqual(await failed, { ok: false, reason: "out of memory" });
  assert.equal(made[0]!.ended, true);
  const next = painter.draw([], SIZE);
  await Promise.resolve();
  assert.equal(made.length, 2);
  made[1]!.emit("message", { data: { id: made[1]!.posted[0]!.id, drawn: { ok: true, url: "data:again" } } });
  assert.deepEqual(await next, { ok: true, url: "data:again" });
});

test("a worker that cannot be started is a reason, and stopping ends the worker", async () => {
  const refusing = fullPainter(CAN_PAINT, () => {
    throw new Error("blocked by policy");
  });
  assert.deepEqual(await refusing?.draw([], SIZE), { ok: false, reason: "blocked by policy" });
  const { made, start } = fakeWorkers();
  const painter = fullPainter(CAN_PAINT, start);
  void painter?.draw([], SIZE);
  await Promise.resolve();
  painter?.stop();
  assert.equal(made[0]!.ended, true);
});
