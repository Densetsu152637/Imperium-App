// Settings -> Editor (D15): kept with the editor's tabs in the app-store document `editor`, so
// nothing here reaches the daemon.

import { setEditorPrefs, useEditorDoc } from "../editor/tabStore.ts";

export function EditorSection() {
  const { prefs } = useEditorDoc();
  return (
    <div className="editor-settings">
      <label>
        <input type="checkbox" checked={prefs.autoSave} onChange={(event) => setEditorPrefs({ autoSave: event.target.checked })} /> Auto save
      </label>
      <p className="muted">Saves a second after you stop typing. Files that ask for a confirmation wait for you.</p>
      <label>
        <input type="checkbox" checked={prefs.wordWrap} onChange={(event) => setEditorPrefs({ wordWrap: event.target.checked })} /> Wrap long lines
      </label>
      <label>
        Tab width{" "}
        <select value={prefs.tabSize} onChange={(event) => setEditorPrefs({ tabSize: Number(event.target.value) })}>
          <option value={2}>2</option>
          <option value={4}>4</option>
          <option value={8}>8</option>
        </select>
      </label>
    </div>
  );
}
