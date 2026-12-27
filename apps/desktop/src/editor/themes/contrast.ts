// WCAG contrast, and the change of OKLCH lightness that reaches a wanted ratio while keeping the
// hue (D25). Colours are `#rrggbb` throughout.

export type Rgb = [number, number, number];

export const toRgb = (hex: string): Rgb => [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16) / 255) as Rgb;
export const toHex = (rgb: Rgb): string => `#${rgb.map((v) => Math.round(Math.min(1, Math.max(0, v)) * 255).toString(16).padStart(2, "0")).join("")}`;

const linear = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const gamma = (v: number) => (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055);

const luminance = (hex: string): number => {
  const [r, g, b] = toRgb(hex).map(linear);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};

export function ratio(a: string, b: string): number {
  const [low, high] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (high + 0.05) / (low + 0.05);
}

function toOklab(hex: string): [number, number, number] {
  const [r, g, b] = toRgb(hex).map(linear);
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}

function fromOklab(L: number, a: number, b: number): string {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const rgb = [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s];
  return toHex(rgb.map((v) => gamma(Math.max(0, v))) as Rgb);
}

/** The colour, unchanged when it already reaches `wanted` on every background; else lighter or darker. */
export function adjust(colour: string, backgrounds: string[], wanted: number): string {
  const passes = (hex: string) => backgrounds.every((background) => ratio(hex, background) >= wanted);
  if (passes(colour)) return colour;
  const [L, a, b] = toOklab(colour);
  for (let step = 1; step <= 100; step += 1) {
    for (const lightness of [L + step / 100, L - step / 100]) {
      if (lightness < 0 || lightness > 1) continue;
      const next = fromOklab(lightness, a, b);
      if (passes(next)) return next;
    }
  }
  return ratio("#ffffff", backgrounds[0]) > ratio("#000000", backgrounds[0]) ? "#ffffff" : "#000000";
}
