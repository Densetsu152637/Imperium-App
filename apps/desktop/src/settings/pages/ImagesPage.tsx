// Settings → Images and video: the media.* daemon settings.

import { configGate, useSettingsPage } from "./context";

export function ImagesPage({ id }: { id: string }) {
  const context = useSettingsPage();
  return configGate(context) ?? context.groupedRows(id);
}
