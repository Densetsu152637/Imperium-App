// Settings → Appearance. Background and Accent are colour rows (ColourSettingRow), which the
// window's `fieldRows` draws here and in search.

import { FIELDS } from "../fields";
import { useSettingsPage } from "./context";

export function AppearancePage() {
  const { fieldRows } = useSettingsPage();
  return <>{fieldRows(FIELDS.filter((field) => field.section === "appearance"))}</>;
}
