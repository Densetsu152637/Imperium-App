// Sets the remembered theme, palettes and transparency before the first paint (index.html). Linked
// rather than inline so the release CSP needs no script hash. Kept in step with THEME_KEY,
// PALETTE_KEYS and GLASS_KEYS in src/shared/boot.ts and the palette names in
// src/settings/colours.ts (test/boot.test.ts).
try {
  const root = document.documentElement;
  const theme = localStorage.getItem("imperium.theme");
  if (theme === "light" || theme === "dark") root.dataset.theme = theme;
  // The colour ids of src/settings/colours.ts.
  const colours = ["white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "rose", "magenta", "violet", "indigo", "blue", "sky", "red"];
  const dark = localStorage.getItem("imperium.palette.dark");
  if (colours.indexOf(dark) >= 0) root.dataset.dark = dark;
  const light = localStorage.getItem("imperium.palette.light");
  if (colours.indexOf(light) >= 0) root.dataset.light = light;
  // The two sliders as fractions from 0 to 1, and whether the window was native glass.
  const fraction = /^(0(\.\d{1,3})?|1(\.0{1,3})?)$/;
  const glass = localStorage.getItem("imperium.glass");
  if (fraction.test(glass)) root.style.setProperty("--glass-t", glass);
  const through = localStorage.getItem("imperium.window");
  if (fraction.test(through)) root.style.setProperty("--window-t", through);
  if (localStorage.getItem("imperium.native") === "on") root.dataset.native = "on";
} catch (error) {}
