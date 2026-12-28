// The presentational pieces the desktop and phone apps share. They take data and callbacks only: no
// settings, command registry or daemon access, so each app supplies those as props. The tokens and
// the command palette's rules are `styles/tokens.css` and `styles/palette.css` (package exports);
// the pure placement and key rules are `floating.ts` and `keyNav.ts` (also package exports).

// Primitives (moved from the desktop in UIX/2).
export { Dialog, DialogNav, DialogNavGroup, DialogNavItem, matches } from "./components/Dialog.tsx";
export { Field } from "./components/Field.tsx";
export { IconButton, type IconButtonProps } from "./components/IconButton.tsx";
export { Kbd } from "./components/Kbd.tsx";
export { LoadingState, Spinner } from "./components/LoadingState.tsx";
export { Menu, type MenuItem } from "./components/Menu.tsx";
export { Select, type SelectOption } from "./components/Select.tsx";
export { Switch } from "./components/Switch.tsx";
export { Tabs, tabPanelProps, type TabItem } from "./components/Tabs.tsx";
export { Tooltip } from "./components/Tooltip.tsx";

// Components added in UIX/2.
export { ConfirmDialog, useConfirm, type ConfirmOptions } from "./components/ConfirmDialog.tsx";
export { InfoTip } from "./components/InfoTip.tsx";
export { Meter, meterFraction, meterTone, type MeterTone } from "./components/Meter.tsx";
export { SegmentedControl, segmentKey, tabStop, type SegmentOption } from "./components/SegmentedControl.tsx";
export { ToastHost, TOAST_SHOWN_MS, type Toast } from "./components/ToastHost.tsx";

// Shared views.
export { ApprovalCard, DECISION_TEXT, type AlwaysChoice, type ApprovalDecision } from "./components/ApprovalCard.tsx";
export { Badge, type BadgeTone } from "./components/Badge.tsx";
export { EmptyState } from "./components/EmptyState.tsx";
export { Markdown, type MarkdownComponents } from "./components/Markdown.tsx";
export { Notice, type NoticeTone } from "./components/Notice.tsx";
export { ThinkingBlock } from "./components/ThinkingBlock.tsx";
export { ToolCall } from "./components/ToolCall.tsx";
export { ToolGroup, WorkLine } from "./components/ToolGroup.tsx";
export { ToolState } from "./components/ToolState.tsx";
export { WaitLine, type WaitHandlers, type WaitLineProps } from "./components/WaitLine.tsx";

// Motion started from script: a change of view cross-fades (docs/22, Motion).
export { canTransition, motionReduced, viewTransition } from "./motion.ts";
export { focusHomeWhenLost } from "./focusHome.ts";

// The interface's names for things, one each (docs/22, Copy and tone).
export { COPY } from "./copy.ts";
