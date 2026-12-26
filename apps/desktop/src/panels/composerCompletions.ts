import { useEffect, useId, useState, type RefObject } from "react";
import type { SessionFile, SessionFilesResult, SessionSkill, SessionSkillsResult } from "@imperium/protocol";
import { addMention, baseName, type Chip } from "../sessions/attachments";
import type { DaemonClient } from "@imperium/client";
import { activeMention, insertMention, mentionToken, syncMentions } from "../sessions/mentions";
import { activeSlash, insertSlash, slashOptions, type SlashOption } from "../sessions/slash";
import type { Next } from "../sessions/keptDrafts";
import { chipKey, type StageAttachment } from "./composerAttachments";

/** Matches the picker asks for at a time. */
const MENTION_LIMIT = 8;

type StateSetter<T> = (next: Next<T>) => void;

type CompletionInputs = {
  draft: string;
  chips: Chip[];
  sessionId: string;
  client: DaemonClient | null;
  field: RefObject<HTMLTextAreaElement | null>;
  setDraft: StateSetter<string>;
  setChips: StateSetter<Chip[]>;
  stage: StageAttachment;
};

/** Caret, file mentions, slash commands and their pickers for the current draft. */
export function useComposerCompletions({ draft, chips, sessionId, client, field, setDraft, setChips, stage }: CompletionInputs) {
  const [caret, setCaret] = useState(0);
  const [found, setFound] = useState<{ files: SessionFile[]; truncated: boolean }>({ files: [], truncated: false });
  const [picked, setPicked] = useState(0);
  // The `@` Esc closed the picker for, so typing on does not reopen it.
  const [dismissed, setDismissed] = useState<number | null>(null);
  const pickerId = useId();
  // The session's skills, for `/`: fetched when a message first starts with `/`.
  const [skills, setSkills] = useState<SessionSkill[] | null>(null);
  const [slashPicked, setSlashPicked] = useState(0);
  // Esc closed the `/` picker; it opens again once the message no longer starts with a name.
  const [slashDismissed, setSlashDismissed] = useState(false);

  // Each session has its own unsent message (useKept); what was looked up for one is dropped.
  useEffect(() => {
    setFound({ files: [], truncated: false });
    setSkills(null);
  }, [sessionId]);

  const mention = activeMention(draft, caret);
  useMentionSearch({ query: mention?.query ?? null, client, sessionId, setFound, setDismissed, setPicked });
  const pickerOpen = mention !== null && dismissed !== mention.start && found.files.length > 0;

  const slashQuery = activeSlash(draft, caret);
  const slashWanted = slashQuery !== null;
  useEffect(() => {
    if (!slashWanted) {
      setSlashDismissed(false);
      return;
    }
    if (skills !== null || !client) return;
    let current = true;
    client
      .call<SessionSkillsResult>("session.skills", { session_id: sessionId })
      .then((result) => current && setSkills(result.skills))
      // An older daemon has no `session.skills`: only the built-in commands are offered.
      .catch(() => current && setSkills([]));
    return () => {
      current = false;
    };
  }, [client, sessionId, slashWanted, skills]);
  const slashChoices = slashQuery === null ? [] : slashOptions(slashQuery, skills ?? []);
  const slashOpen = !pickerOpen && !slashDismissed && slashChoices.length > 0;
  useEffect(() => setSlashPicked(0), [slashQuery]);

  const chooseSlash = (option: SlashOption) => {
    const next = insertSlash(draft, option);
    setDraft(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => {
      field.current?.focus();
      field.current?.setSelectionRange(next.caret, next.caret);
    });
  };

  const chooseMention = (file: SessionFile) => {
    if (!mention) return;
    const token = mentionToken(file.relative);
    const next = insertMention(draft, mention, file.relative);
    setDraft(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => {
      field.current?.focus();
      field.current?.setSelectionRange(next.caret, next.caret);
    });
    if (chips.some((chip) => chip.mention === token)) return;
    const key = chipKey();
    setChips((all) => addMention(all, key, token, file.relative, file.directory ? file.path : undefined));
    if (!file.directory) void stage(key, { name: baseName(file.path), path: file.path, mention: true });
  };

  // Deleting a mention's token from the message drops its chip.
  useEffect(() => {
    setChips((all) => {
      const kept = syncMentions(all, draft);
      return kept.length === all.length ? all : kept;
    });
  }, [draft]);


  return { mention, found, picked, pickerId, pickerOpen, setPicked, setDismissed, setCaret,
    slashOpen, slashQuery, slashChoices, slashPicked, setSlashPicked, setSlashDismissed, chooseSlash, chooseMention, skills };
}

type MentionSearch = Pick<CompletionInputs, "sessionId" | "client"> & {
  query: string | null;
  setFound: (value: { files: SessionFile[]; truncated: boolean }) => void;
  setDismissed: (value: number | null) => void;
  setPicked: (value: number) => void;
};

function useMentionSearch({ query, client, sessionId, setFound, setDismissed, setPicked }: MentionSearch) {
  useEffect(() => {
    if (query === null || !client) {
      setFound({ files: [], truncated: false });
      setDismissed(null);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      client
        .call<SessionFilesResult>("session.files", { session_id: sessionId, query, limit: MENTION_LIMIT })
        .then((result) => {
          if (!current) return;
          setFound({ files: result.files, truncated: result.truncated });
          setPicked(0);
        })
        .catch(() => current && setFound({ files: [], truncated: false }));
    }, 80);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [client, sessionId, query]);
}
