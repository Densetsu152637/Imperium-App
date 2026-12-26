// The usability journeys of the UI plan as browser checks on the fake daemon (see
// journeys/journey.ts). Each runs to its end state, which is then checked in reduced-transparency
// mode (no backdrop-filter anywhere, no serious accessibility violation) and saved in every theme
// and window size (matrix.ts).

import { expectAccessible } from "./a11y.ts";
import { expect, test } from "./fixtures.ts";
import { JOURNEYS } from "./journeys/index.ts";
import { captureMatrix } from "./matrix.ts";
import { cancelledByReload } from "./reload-errors.ts";
import { expectReducedTransparency, reduceTransparency } from "./transparency.ts";

/** The app's own default arrangement, with the demo environment and its session selected. */
const LAYOUT = { environment: "env-demo", session: "s1" };

// The plan's first window size, in the default theme (dark).
test.use({ viewport: { width: 1440, height: 900 }, colorScheme: "dark" });

for (const journey of JOURNEYS) {
  test.describe(journey.id, () => {
    test.use({ store: { layout: LAYOUT, ...journey.store } });
    test(`${journey.id}: ${journey.title}`, async ({ page, daemon, native, browserName }, testInfo) => {
      const errors: string[] = [];
      // Every error counts but the one a reload causes in WebKit, and that only while the page reloads (#844).
      const collect = (text: string) => cancelledByReload(page, browserName, text) || errors.push(text);
      page.on("pageerror", (error) => collect(String(error)));
      page.on("console", (message) => {
        if (message.type() === "error") collect(message.text());
      });
      await journey.run({ page, daemon, native });
      expect(errors.filter((error) => !(journey.expectedErrors ?? []).some((known) => known.test(error)))).toEqual([]);

      await reduceTransparency(page);
      await expectReducedTransparency(page);
      await expectAccessible(page, journey.id);
      await captureMatrix(page, testInfo, journey.id, journey.extraSizes);
    });
  });
}
