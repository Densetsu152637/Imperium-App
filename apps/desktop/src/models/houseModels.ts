// When the new-session view suggests Imperium's own model (models/local/PrincepsCard.tsx). Which
// model, if any, the daemon says (`models.house`); nothing here names one or where to get it.
// Pure, so the rule is tested without a window (test/houseModels.test.ts).

import type { LocalModelRow, ModelHouseStatus } from "@imperium/protocol";
import { isHouseRow, offered } from "./local/princeps.ts";

/** What the daemon reported about the models the user has. */
export type ModelInventory = {
  /** Hosted table rows with an endpoint configured. */
  hostedConfigured: number;
  /** Local models found in the model folders, usable or not. */
  localFound: number;
  /** `models.default`, when set. */
  defaultModel: string | null;
  /** Whether the daemon has reported both model lists; until then nothing is known to be missing. */
  loaded: boolean;
  /** `models.local.enabled`; absent counts as on. The house model is local, so none is suggested while it is off. */
  localEnabled?: boolean;
};

/** True when the user has any model at all: then the suggestion never shows. */
export const hasAnyModel = (inventory: ModelInventory): boolean =>
  inventory.hostedConfigured > 0 || inventory.localFound > 0 || inventory.defaultModel !== null;

/**
 * The local models the user has besides the suggested one. No file of the house package counts
 * against its own suggestion: the card still offers to make a downloaded one the default, and to
 * resume one that broke off after some of its files were already in place.
 */
export const foundBesides = (rows: Pick<LocalModelRow, "path">[]): number => rows.filter((row) => !isHouseRow(row)).length;

/**
 * What the new-session view suggests: null for no card (before the model lists have loaded, once
 * the user has dismissed it or has a model, or while local models are off, the default), else the
 * models the daemon offers. An empty list is the card saying Imperium's model is still in training.
 */
export function houseModelSuggestion(
  inventory: ModelInventory,
  dismissed: boolean,
  house: ModelHouseStatus | null = null,
): ModelHouseStatus[] | null {
  if (!inventory.loaded || dismissed || hasAnyModel(inventory) || inventory.localEnabled === false) return null;
  return offered(house) ? [house] : [];
}
