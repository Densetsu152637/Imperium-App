// The model of a persistent agent: the local models that are on are offered beside the hosted
// ones, and a model turned on while the window is open appears.

import { fakeSwitchedModels, MODEL_TABLE } from "./fake-data.ts";
import { expect, test } from "./fixtures.ts";
import { openApp, panel } from "./journeys/journey.ts";

test("a new agent is offered the local models that are on, and its choice is sent", async ({ page, daemon }) => {
  daemon.models = MODEL_TABLE;
  const local = fakeSwitchedModels(daemon, ["tiny-on", "tiny-off"], ["tiny-off"]);
  daemon.on("environments.agent_create", (params) => ({ ...(params as object), id: "agent-1", session_id: null, started: true }));
  await openApp(page);
  await panel(page, "Projects").getByRole("button", { name: "More for demo", exact: true }).click();
  await page.getByRole("menuitem", { name: "Edit", exact: true }).click();
  const dialog = page.getByRole("dialog").filter({ has: page.getByRole("button", { name: "Folders & runtime" }) });
  await dialog.getByRole("button", { name: "Agents", exact: true }).click();
  await dialog.getByRole("button", { name: "Add agent" }).click();
  await dialog.getByRole("textbox", { name: "Name" }).filter({ visible: true }).fill("Reviewer");

  const model = dialog.getByRole("combobox", { name: "Model", exact: true });
  await model.click();
  const list = page.getByRole("listbox", { name: "Model", exact: true });
  await expect(list.getByRole("option", { name: /Default model/ })).toBeVisible();
  await expect(list.getByRole("option", { name: /tiny-on/ })).toBeVisible();
  await expect(list.getByRole("option", { name: /tiny-off/ })).toHaveCount(0);
  await expect(list).toContainText("On this computer");
  await expect(list).toContainText("Hosted");
  await page.keyboard.press("Escape");

  local.disabled.clear();
  await model.click();
  await list.getByRole("option", { name: /tiny-off/ }).click();
  await dialog.getByRole("button", { name: "Add", exact: true }).click();
  await expect.poll(() => daemon.called("environments.agent_create")).toEqual([expect.objectContaining({ model: "llamacpp:tiny-off" })]);
});
