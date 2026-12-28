// The Files panel's header menu: what the user does with the open file and the tree. Pure, so the
// rules (an item needs a text file, or any file) are tested without a window (test/filesView.test.ts).

import { Copy, CopyCheck, Eye, EyeOff, FolderSearch, Hash, RefreshCw, Search } from "lucide-react";

import type { MenuItem } from "../components/Menu.tsx";
import type { FilesModel } from "./useFiles.ts";

/** The items of the panel's ⋯ menu, for the state `model` holds. */
export function filesMenu(
  model: Pick<FilesModel, "shown" | "file" | "connected" | "find" | "goToLine" | "refreshAll" | "copy" | "canReveal" | "onServer" | "reveal"> & { tree: Pick<FilesModel["tree"], "showIgnored" | "setShowIgnored"> },
): MenuItem[] {
  const text = model.shown.kind === "file" && model.shown.view.kind === "text";
  const open = model.file !== null;
  const { showIgnored, setShowIgnored } = model.tree;
  return [
    { label: "Find in file", icon: Search, onSelect: model.find, disabled: !text, reason: text ? undefined : "Open a text file to search it." },
    { label: "Go to line", icon: Hash, onSelect: model.goToLine, disabled: !text, reason: text ? undefined : "Open a text file to go to a line." },
    { label: "Refresh", icon: RefreshCw, onSelect: model.refreshAll, disabled: !model.connected, reason: model.connected ? undefined : "The daemon is away.", separatorBefore: true },
    {
      label: showIgnored ? "Hide ignored files" : "Show ignored files",
      icon: showIgnored ? EyeOff : Eye,
      onSelect: () => setShowIgnored(!showIgnored),
    },
    { label: "Copy path", icon: Copy, onSelect: () => model.copy("absolute"), disabled: !open, reason: open ? undefined : "Open a file first.", separatorBefore: true },
    { label: "Copy relative path", icon: CopyCheck, onSelect: () => model.copy("relative"), disabled: !open, reason: open ? undefined : "Open a file first." },
    {
      label: "Reveal in folder",
      icon: FolderSearch,
      onSelect: model.reveal,
      disabled: !open || !model.canReveal || model.onServer || !model.connected,
      reason: !model.canReveal ? "Only in the desktop app." : model.onServer ? "The file is on the server, not on this computer." : !open ? "Open a file first." : model.connected ? undefined : "The daemon is away.",
    },
  ];
}
