// Settings → Notifications: sounds, system notifications and the test.

import { NotificationExtras } from "../AppPanes";
import { FIELDS } from "../fields";
import { useSettingsPage } from "./context";

export function NotificationsPage() {
  const { fieldRows } = useSettingsPage();
  return (
    <>
      {fieldRows(FIELDS.filter((field) => field.section === "notifications"))}
      <NotificationExtras />
    </>
  );
}
