// Settings → General's chat rows, and the push-to-talk key, which shows in Keyboard.

import { TRANSCRIPT_VIEWS } from "@imperium/client";

import { choices, type Field } from "./types.ts";

export const CHAT_FIELDS: Field[] = [
  // Chat
  {
    key: "sendKey",
    section: "chat",
    label: "Send with",
    description: "Which key sends a message; the other inserts a new line.",
    control: { type: "select", options: choices([["enter", "Enter"], ["mod-enter", "Ctrl+Enter"]]) },
  },
  {
    key: "renderMarkdown",
    section: "chat",
    label: "Render Markdown",
    description: "Show agent replies formatted; off shows the raw text. Each session can still switch.",
    control: { type: "toggle" },
  },
  {
    key: "wrapCode",
    section: "chat",
    label: "Wrap long code lines",
    description: "Wrap code and tool output instead of scrolling sideways.",
    control: { type: "toggle" },
  },
  {
    key: "transcriptView",
    section: "chat",
    label: "Session output",
    description: `How much of the agent's work a session shows. ${TRANSCRIPT_VIEWS.map((view) => `${view.label}: ${view.description}`).join(" ")}`,
    control: { type: "select", options: TRANSCRIPT_VIEWS.map(({ value, label }) => ({ value, label })) },
  },
  {
    key: "autoScroll",
    section: "chat",
    label: "Follow new output",
    description: "Scroll to the newest message as the agent writes, until you scroll up.",
    control: { type: "toggle" },
  },
  {
    key: "pushToTalkKey",
    section: "shortcuts",
    label: "Push-to-talk key",
    description:
      "Hold it in a session to record, release to put the words in the message box (not sent); Esc cancels. The mic button does the same. Needs speech-to-text: Settings → Speech → Push-to-talk transcription.",
    control: {
      type: "select",
      options: choices([
        ["Ctrl+Space", "Ctrl+Space"],
        ["Alt+Space", "Alt+Space"],
        ["Ctrl+Shift+Space", "Ctrl+Shift+Space"],
        ["F8", "F8"],
        ["off", "Off (mic button only)"],
      ]),
    },
  },
];
