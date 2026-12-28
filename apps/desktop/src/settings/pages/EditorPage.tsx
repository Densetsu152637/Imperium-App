// Settings → Editor: themes, language servers, format and check on save.

import { EditorSection } from "../EditorSection.tsx";
import { useSettingsPage } from "./context";

export function EditorPage() {
  const { paneRows } = useSettingsPage();
  return (
    <>
      <EditorSection />
      {paneRows("editor")}
    </>
  );
}
