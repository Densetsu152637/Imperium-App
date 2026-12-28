// Settings → Speech: speech to text, voice, reading aloud and the consents.

import { VoiceConsents } from "../VoiceConsents";
import { configGate, useSettingsPage } from "./context";

export function SpeechPage({ id }: { id: string }) {
  const context = useSettingsPage();
  return (
    configGate(context) ?? (
      <>
        {context.groupedRows(id)}
        <VoiceConsents client={context.paneClient} />
      </>
    )
  );
}
