// Settings → Models: the model configuration, the daemon's model settings, the runtimes that are
// not installed, and the benchmark.

import { BenchmarkSection } from "../../components/BenchmarkSection";
import { Row } from "../../components/SettingsRow";
import { ModelsHead } from "../AppPanes";
import { RUNTIMES, runtimeShown, TUNED_PROFILES } from "../runtimesPresent";
import { configGate, useSettingsPage } from "./context";

export function ModelsPage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const { client, config, guard, props, onServer, addFolder, groupedRows, installedRuntimes, openSection } = context;
  const absent = installedRuntimes === null ? [] : RUNTIMES.filter((runtime) => !runtimeShown(runtime, installedRuntimes, config!.entries));
  // The llama.cpp section edits the tuned profiles; without that section, the row stays here.
  const llamacpp = runtimeShown(RUNTIMES[0], installedRuntimes, config!.entries);
  return (
    <>
      <ModelsHead onOpenModels={guard.closeThen(props.onOpenModels)} onAddFolder={onServer ? undefined : () => void addFolder()} />
      {groupedRows(id, (key) => !(llamacpp && key === TUNED_PROFILES))}
      {absent.length > 0 && (
        <section className="settings-section" aria-label="Not installed">
          <h3 className="settings-subhead">Not installed</h3>
          {absent.map((runtime) => (
            <Row key={runtime.pane} label={runtime.label} description="Not installed.">
              <button type="button" aria-label={`Set up (open ${runtime.label} settings)`} onClick={() => openSection(runtime.pane)}>
                Set up
              </button>
            </Row>
          ))}
        </section>
      )}
      <BenchmarkSection client={client!} />
    </>
  );
}
