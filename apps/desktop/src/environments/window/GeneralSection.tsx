// The environment window's General section.

import { Search } from "lucide-react";

import { ColourRow } from "../../components/ColourRow";
import { Field } from "../../components/Field";
import { Select } from "../../components/Select";
import { GlyphSvg, ProjectIcon, tileOptions } from "../projectIcons";
import { Group } from "./Group";
import type { WindowActions } from "./windowActions";
import type { WindowState } from "./windowState";

/** The colour of the icon's background: the row Appearance uses, with the same colours. */
function ColourPicker({ w }: { w: WindowState }) {
  const { choice, initialChoice, setChoice } = w;
  return (
    <Group label="Colour" hint="The icon's background.">
      <ColourRow
        label="Colour"
        options={tileOptions(initialChoice.color, choice.color)}
        value={choice.color.toLowerCase()}
        onChange={(color) => setChoice((value) => ({ ...value, color }))}
      />
    </Group>
  );
}

/** The General section: name, icon, colour and pet. */
export function GeneralSection({ w, a }: { w: WindowState; a: WindowActions }) {
  const { name, setName, choice, setChoice, query, setQuery, pet, setPet, installedPets, nameInput, icons, disabled } = w;
  const { saveEnvironment } = a;
  return (
    <div className="environment-section">
      <Field label="Name" hint="Shown in the Projects panel and wherever the environment is picked.">
        <input
          ref={nameInput}
          type="text"
          value={name}
          placeholder="Environment name"
          onChange={(event) => setName(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              event.preventDefault();
              saveEnvironment();
            }
          }}
        />
      </Field>
      <Group label="Icon" hint="Drawn beside the environment's name; pick a glyph, then a colour.">
        <div className="environment-icon-picker">
          <span className="environment-preview">
            <ProjectIcon choice={choice} />
          </span>
          <div className="environment-icon-choices">
            <label className="search-field environment-icon-search">
              <Search aria-hidden="true" />
              <input
                type="search"
                placeholder="Search icons"
                aria-label="Search icons"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  // Escape clears the search first, then closes the window.
                  if (event.key === "Escape" && query) {
                    event.stopPropagation();
                    event.nativeEvent.stopImmediatePropagation();
                    setQuery("");
                  }
                }}
              />
            </label>
            <div className="tile-grid icon-choices" role="radiogroup" aria-label="Icon">
              {icons.map((glyph) => (
                <button
                  key={glyph}
                  type="button"
                  role="radio"
                  className="tile-choice"
                  title={glyph}
                  aria-label={glyph}
                  aria-checked={glyph === choice.icon}
                  onClick={() => setChoice((value) => ({ ...value, icon: glyph }))}
                >
                  <GlyphSvg glyph={glyph} />
                </button>
              ))}
              {icons.length === 0 && <p className="muted tile-grid-empty">No icon matches “{query}”.</p>}
            </div>
          </div>
        </div>
      </Group>
      <ColourPicker w={w} />
      <Field
        label="Pet"
        hint="The default pet for this environment's sessions in the nursery, unless the nursery says otherwise."
      >
        <Select
          value={pet}
          disabled={disabled}
          options={[
            { value: "", label: "Nursery default" },
            // A saved pet that is no longer installed stays selectable until changed.
            ...(pet && !installedPets.some((p) => p.id === pet) ? [{ value: pet, label: pet }] : []),
            ...installedPets.map((p) => ({ value: p.id, label: p.name })),
          ]}
          onChange={setPet}
        />
      </Field>
    </div>
  );
}
