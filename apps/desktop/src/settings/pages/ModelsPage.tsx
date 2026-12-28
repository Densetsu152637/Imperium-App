// Settings → Models: the model configuration, the daemon's model settings, the runtimes that are
// not installed, and the benchmark.

import { BenchmarkSection } from "../../components/BenchmarkSection";
import { Row } from "../../components/SettingsRow";
import { ModelsHead } from "../AppPanes";
import { RUNTIMES, runtimeShown } from "../runtimesPresent";
import { configGate, useSettingsPage } from "./context";

export function ModelsPage({ id }: { id: string }) {
  const context = useSettingsPage();
  const gate = configGate(context);
  if (gate) return gate;
  const { client, config, guard, props, onServer, addFolder, groupedRows, installedRuntimes, openSection } = context;
  const absent = installedRuntimes === null ? [] : RUNTIMES.filter((runtime) => !runtimeShown(runtime, installedRuntimes, config!.entries));
  return (
    <>
      <ModelsHead onOpenModels={guard.closeThen(props.onOpenModels)} onAddFolder={onServer ? undefined : () => void addFolder()} />
      {groupedRows(id)}
      {absent.length > 0 && (
        <section className="settings-section" aria-label="Other runtimes">
          <h3 className="settings-subhead">Other runtimes</h3>
          {absent.map((runtime) => (
            <Row key={runtime.pane} label={runtime.label} description="Not installed.">
              <button type="button" aria-label={`Open ${runtime.label} settings`} onClick={() => openSection(runtime.pane)}>
                Open
              </button>
            </Row>
          ))}
        </section>
      )}
      <BenchmarkSection client={client!} />
    </>
  );
}
