// Settings -> Editor (D15): kept with the editor's tabs in the app-store document `editor`, so
// nothing here reaches the daemon.

import { useState } from "react";

import { adjustForContrast, importTheme, lowContrast, THEME_MAX_BYTES } from "../editor/themes/importer.ts";
import { removeTheme, saveTheme, useThemes } from "../editor/themes/store.ts";
import { setEditorPrefs, useEditorDoc } from "../editor/tabStore.ts";

export function EditorSection() {
  const { prefs } = useEditorDoc();
  const themes = useThemes();
  const [report, setReport] = useState<string[]>([]);
  const chosen = themes.find((theme) => theme.id === prefs.theme);
  const load = async (file: File) => {
    // Refused by size before it is read.
    if (file.size > THEME_MAX_BYTES) return setReport(["The theme is over 1 MiB."]);
    const result = importTheme(await file.text(), file.name);
    if (!result.theme) return setReport(result.report);
    if (!saveTheme(result.theme)) return setReport(["There is no room for another theme. Remove one first."]);
    setEditorPrefs({ theme: result.theme.id });
    setReport(result.report);
  };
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
      <label>
        Editor theme{" "}
        <select value={chosen ? chosen.id : "app"} onChange={(event) => setEditorPrefs({ theme: event.target.value })}>
          <option value="app">Follow app</option>
          {themes.map((theme) => (
            <option key={theme.id} value={theme.id}>
              {theme.name}
            </option>
          ))}
        </select>
      </label>
      <label>
        Import a VS Code theme{" "}
        <input
          type="file"
          accept=".json,.jsonc"
          onChange={(event) => {
            const file = event.target.files?.[0];
            if (file) void load(file);
            event.target.value = "";
          }}
        />
      </label>
      {chosen && lowContrast(chosen) && (
        <button type="button" onClick={() => saveTheme(adjustForContrast(chosen))}>
          Adjust for contrast
        </button>
      )}
      {chosen && (
        <button type="button" onClick={() => removeTheme(chosen.id)}>
          Remove theme
        </button>
      )}
      {report.length > 0 && (
        <ul role="status">
          {report.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      )}
    </div>
  );
}
