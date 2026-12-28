import { ArrowUp, ListPlus, Mic, Paperclip, X } from "lucide-react";
import type { SendMode } from "@imperium/protocol";
import { MentionPicker, mentionOptionId } from "../components/MentionPicker";
import { SlashPicker, slashOptionId } from "../components/SlashPicker";
import { IconButton } from "../components/IconButton";
import { Select } from "../components/Select";
import { Tooltip } from "../components/Tooltip";
import type { useSettings } from "../settings/settings";
import { formatElapsed } from "../sessions/voice";
import { languageOptions } from "../sessions/dictation";
import { microphoneLive } from "../sessions/capture";
import { consentText, transcribingText } from "../sessions/voiceConsent";
import { sendKeyLabel } from "./composerSend";
import { useId, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent, type RefObject } from "react";
import type { useComposerCompletions } from "./composerCompletions";
import type { useComposerVoice } from "./composerVoice";
import { SpeechInstallCard } from "../sessions/SpeechInstallCard";

type Voice = ReturnType<typeof useComposerVoice>;
type Settings = ReturnType<typeof useSettings>;

export function ComposerVoiceStatus({ ptt, now, dispatch, sentTo, consent, notice, needs, dismissNeeds, client, dismissNotice, mode, provisional, announced }: Voice) {
  const live = useSyncExternalStore(microphoneLive.subscribe, microphoneLive.get, microphoneLive.get);
  const consentId = useId();
  return (
    <>
      <span className="visually-hidden" role="status">
        {announced}
      </span>
      {provisional && (
        <div className="ptt-provisional">
          <span className="ptt-provisional-label">Provisional:</span> <em>{provisional}</em>
        </div>
      )}
      {(ptt.phase !== "idle" || live) && (
        <div className={`ptt-status ${ptt.phase}`} role={ptt.phase === "error" ? "alert" : "status"}>
          {(ptt.phase === "recording" || live) && (
            <>
              <Mic aria-hidden="true" size={14} /> <span className="ptt-dot" aria-hidden="true" /> Recording
              {ptt.phase === "recording" && (
                <>
                  {/* The clock ticks: hidden, so the status is not read out again every second. */}
                  <span aria-hidden="true"> {formatElapsed(now - ptt.since)}</span> ·{" "}
                  {mode() === "toggle" ? "press again" : "release"} to transcribe, Esc to cancel
                </>
              )}
            </>
          )}
          {ptt.phase === "transcribing" && !consent && transcribingText(sentTo)}
          {ptt.phase === "error" && (
            <>
              <span>{ptt.message}</span>
              <IconButton icon={X} label="Dismiss" size="sm" onClick={() => dispatch({ type: "dismiss" })} />
            </>
          )}
        </div>
      )}
      {consent && (
        <div
          className="ptt-status consent"
          role="alertdialog"
          aria-label="Send speech to a hosted service"
          aria-describedby={consentId}
          onKeyDown={(event) => {
            if (event.key !== "Escape") return;
            event.preventDefault();
            event.stopPropagation();
            consent.answer(null);
          }}
        >
          <span id={consentId}>{consentText(consent.ask)}</span>
          <button type="button" onClick={() => consent.answer("once")}>
            Allow once
          </button>
          <button type="button" onClick={() => consent.answer("always")}>
            Always for this endpoint
          </button>
          {/* Focus starts on the answer that sends nothing. */}
          <button type="button" autoFocus onClick={() => consent.answer(null)}>
            Cancel
          </button>
        </div>
      )}
      {needs && client && <SpeechInstallCard client={client} needs={needs} onClose={dismissNeeds} />}
      {notice && (
        <div className="ptt-status" role="status">
          <span>{notice}</span>
          <IconButton icon={X} label="Dismiss notice" size="sm" onClick={dismissNotice} />
        </div>
      )}
    </>
  );
}

function ComposerMic({ ptt, pttRef, dispatch, shortcut, mode }: Voice & { shortcut: Settings["pushToTalkKey"] }) {
  const recording = ptt.phase === "recording";
  const keys = mode() === "toggle" ? `press ${shortcut} to start and stop` : `hold ${shortcut}`;
  return (
    <IconButton
      icon={Mic}
      label={recording ? "Recording: press to transcribe" : "Talk"}
      tooltip={
        shortcut === "off"
          ? "Press to record; press again to transcribe into the message"
          : `Press to record, press again to transcribe (or ${keys})`
      }
      className={`composer-tool mic${recording ? " recording" : ""}`}
      aria-pressed={recording}
      disabled={ptt.phase === "transcribing"}
      // Pointer, Enter and Space all toggle, in both key modes.
      onClick={() =>
        dispatch(
          pttRef.current.phase === "recording" ? { type: "stop", at: Date.now() } : { type: "press", at: Date.now() },
        )
      }
    />
  );
}

type MessageFieldProps = {
  field: RefObject<HTMLTextAreaElement | null>;
  draft: string;
  placeholder: string;
  setDraft: (text: string) => void;
  completions: ReturnType<typeof useComposerCompletions>;
  attachFiles: (files: File[]) => void;
  send: (mode?: SendMode) => void;
  sendKey: Settings["sendKey"];
};

function ComposerMessageField({ field, draft, placeholder, setDraft, completions, attachFiles, send, sendKey }: MessageFieldProps) {
  const { pickerId, pickerOpen, found, picked, setPicked, chooseMention, setCaret,
    slashOpen, slashChoices, slashPicked, setSlashPicked, chooseSlash } = completions;
  return (
    <>
      {slashOpen && (
        <SlashPicker
          id={pickerId}
          options={slashChoices}
          index={Math.min(slashPicked, slashChoices.length - 1)}
          onChoose={chooseSlash}
          onHover={setSlashPicked}
        />
      )}
      {pickerOpen && (
        <MentionPicker
          id={pickerId}
          files={found.files}
          index={picked}
          truncated={found.truncated}
          onChoose={chooseMention}
          onHover={setPicked}
        />
      )}
      <textarea
        ref={field}
        value={draft}
        aria-label="Message"
        placeholder={placeholder}
        role={pickerOpen || slashOpen ? "combobox" : undefined}
        aria-expanded={pickerOpen || slashOpen || undefined}
        aria-controls={pickerOpen || slashOpen ? pickerId : undefined}
        aria-activedescendant={
          pickerOpen
            ? mentionOptionId(pickerId, picked)
            : slashOpen
              ? slashOptionId(pickerId, Math.min(slashPicked, slashChoices.length - 1))
              : undefined
        }
        onChange={(event) => {
          setDraft(event.target.value);
          setCaret(event.target.selectionStart);
        }}
        onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
        onPaste={(event) => {
          const files = [...event.clipboardData.files];
          if (files.length === 0) return;
          event.preventDefault();
          attachFiles(files);
        }}
        onKeyDown={(event) => handleMessageKey(event, completions, send, sendKey)}
        rows={1}
      />

    </>
  );
}

function handleMessageKey(
  event: ReactKeyboardEvent<HTMLTextAreaElement>, completions: MessageFieldProps["completions"],
  send: MessageFieldProps["send"], sendKey: MessageFieldProps["sendKey"],
) {
  const { mention, found, picked, pickerOpen, setPicked, setDismissed,
    slashOpen, slashQuery, slashChoices, slashPicked, setSlashPicked, setSlashDismissed, chooseSlash, chooseMention } = completions;
  if (slashOpen) {
    const last = slashChoices.length - 1;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      setSlashPicked((index) => (index + step < 0 ? last : index + step > last ? 0 : index + step));
      return;
    }
    // Tab completes; Enter completes too unless the name is already whole, which sends it.
    const chosen = slashChoices[Math.min(slashPicked, last)];
    if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey && chosen.name !== slashQuery)) {
      event.preventDefault();
      chooseSlash(chosen);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      setSlashDismissed(true);
      return;
    }
  }
  if (pickerOpen && mention) {
    const last = found.files.length - 1;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      setPicked((index) => (index + step < 0 ? last : index + step > last ? 0 : index + step));
      return;
    }
    if ((event.key === "Enter" && !event.shiftKey) || event.key === "Tab") {
      event.preventDefault();
      chooseMention(found.files[Math.min(picked, last)]);
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      setDismissed(mention.start);
      return;
    }
  }
  if (event.key !== "Enter") return;
  const modified = event.ctrlKey || event.metaKey;
  if (modified && event.shiftKey) {
    event.preventDefault();
    send("steer");
    return;
  }
  const sends = sendKey === "enter" ? !event.shiftKey && !modified : modified;
  if (sends) {
    event.preventDefault();
    send();
  }
}

type FormProps = Omit<MessageFieldProps, "sendKey"> & {
  picker: RefObject<HTMLInputElement | null>;
  choose: () => Promise<void>;
  voice: Voice;
  settings: Pick<Settings, "sendKey" | "pushToTalkKey">;
  busy: boolean;
  ready: boolean;
  offline: boolean;
  /** Why files are not attached from this computer; null when they are. */
  attachBlocked: string | null;
};

/** The paperclip where files are not attached. Its reason is always its description, not only while the tooltip shows. */
function AttachBlocked({ reason }: { reason: string }) {
  const reasonId = useId();
  return (
    <>
      <Tooltip text={reason} describe={false}>
        <button type="button" className="icon-only ghost composer-tool" aria-label="Attach files" aria-disabled="true" aria-describedby={reasonId}>
          <Paperclip aria-hidden="true" />
        </button>
      </Tooltip>
      <span id={reasonId} className="visually-hidden">
        {reason}
      </span>
    </>
  );
}

export function ComposerForm({ picker, choose, voice, settings, busy, ready, offline, attachBlocked, ...fieldProps }: FormProps) {
  const { send, attachFiles } = fieldProps;
  return (
    <form
      className="composer"
      onSubmit={(event) => {
        event.preventDefault();
        send();
      }}
    >
      {attachBlocked === null ? (
        <IconButton
          icon={Paperclip}
          label="Attach files"
          tooltip="Attach files (or paste, or drop them here)"
          className="composer-tool"
          onClick={() => void choose()}
        />
      ) : (
        <AttachBlocked reason={attachBlocked} />
      )}
      <input
        ref={picker}
        type="file"
        multiple
        hidden
        onChange={(event) => {
          attachFiles([...(event.target.files ?? [])]);
          event.target.value = "";
        }}
      />
      <ComposerMessageField {...fieldProps} sendKey={settings.sendKey} />
      {voice.status && (
        <Select
          className="composer-tool dictation-language"
          size="small"
          aria-label="Dictation language"
          value={voice.status.language}
          options={languageOptions(voice.status.language).map(([value, label]) => ({ value, label }))}
          onChange={voice.setLanguage}
        />
      )}
      <ComposerMic {...voice} shortcut={settings.pushToTalkKey} />
      <IconButton
        type="submit"
        icon={busy ? ListPlus : ArrowUp}
        label={busy ? "Queue" : "Send"}
        tooltip={offline ? "Imperium Core is not connected" : `${busy ? "Queue for after this turn" : "Send"} (${sendKeyLabel(settings.sendKey)})`}
        variant="primary"
        className="send"
        disabled={!ready || offline}
      />
    </form>
  );
}
