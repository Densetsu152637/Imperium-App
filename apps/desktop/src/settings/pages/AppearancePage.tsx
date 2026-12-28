// Settings → Appearance.

import { FIELDS } from "../fields";
import { useSettingsPage } from "./context";

export function AppearancePage() {
  const { fieldRows } = useSettingsPage();
  return <>{fieldRows(FIELDS.filter((field) => field.section === "appearance"))}</>;
}
