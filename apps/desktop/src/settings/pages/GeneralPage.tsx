// Settings → General: start-up, and the chat rows (the old Chat section).

import { FIELDS } from "../fields";
import { useSettingsPage } from "./context";

export function GeneralPage({ id }: { id: string }) {
  const { fieldRows } = useSettingsPage();
  return <>{fieldRows(FIELDS.filter((field) => field.section === id))}</>;
}
