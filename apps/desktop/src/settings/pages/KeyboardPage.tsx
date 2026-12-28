// Settings → Keyboard: the shortcuts, the push-to-talk key and the recording key and mode.

import { ShortcutsSection } from "../../components/ShortcutsSection";
import { FIELDS } from "../fields";
import { useSettingsPage } from "./context";

export function KeyboardPage() {
  const { settings, onChange, fieldRows, paneRows } = useSettingsPage();
  return (
    <>
      <ShortcutsSection settings={settings} onChange={onChange} />
      {fieldRows(FIELDS.filter((field) => field.section === "shortcuts"))}
      {paneRows("shortcuts")}
    </>
  );
}
