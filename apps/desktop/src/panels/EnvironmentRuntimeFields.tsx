// Where an environment's tools run (this machine, Docker, WSL, or SSH), a Test button that checks
// the saved runtime can be reached, and the project-worktrees switch, as rows of the environment
// window's Folders & runtime section. Controlled: the host (the environment window) keeps the
// values and saves them.

import { useState } from "react";

import type { EnvironmentRuntime, RuntimeTestResult } from "@imperium/protocol";

import { Field } from "../components/Field.tsx";
import { Notice } from "@imperium/ui";
import { Select } from "../components/Select.tsx";
import { Row } from "../components/SettingsRow.tsx";
import { Switch } from "../components/Switch.tsx";
import { WORKTREE_LABELS, remoteWorktreeNotice, worktreeOverridePlaceholder } from "../environments/environmentSections.ts";

type Kind = EnvironmentRuntime["kind"];

const KINDS: { value: Kind; label: string; description: string }[] = [
  {
    value: "local",
    label: "This machine",
    description: "Under the configured isolation tier",
  },
  {
    value: "docker",
    label: "Docker",
    description: "A container from an image, or a running container",
  },
  {
    value: "wsl",
    label: "WSL",
    description: "A Windows Subsystem for Linux distribution",
  },
  {
    value: "ssh",
    label: "SSH",
    description: "A host from your SSH config, or user@host:port",
  },
];

/** The fields of a runtime being edited, kept as text whatever the kind. */
export type RuntimeDraft = {
  kind: Kind;
  image: string;
  container: string;
  distro: string;
  host: string;
};

export const draftOf = (runtime: EnvironmentRuntime | undefined): RuntimeDraft => {
  const draft: RuntimeDraft = {
    kind: runtime?.kind ?? "local",
    image: "",
    container: "",
    distro: "",
    host: "",
  };
  if (runtime?.kind === "docker")
    return {
      ...draft,
      image: runtime.image,
      container: runtime.container ?? "",
    };
  if (runtime?.kind === "wsl") return { ...draft, distro: runtime.distro };
  if (runtime?.kind === "ssh") return { ...draft, host: runtime.host };
  return draft;
};

/** The runtime a draft describes, or why it is not complete. */
export function runtimeOf(draft: RuntimeDraft): EnvironmentRuntime | string {
  switch (draft.kind) {
    case "local":
      return { kind: "local" };
    case "docker":
      if (!draft.image.trim()) return "Name the Docker image.";
      return draft.container.trim()
        ? {
            kind: "docker",
            image: draft.image.trim(),
            container: draft.container.trim(),
          }
        : { kind: "docker", image: draft.image.trim() };
    case "wsl":
      return draft.distro.trim() ? { kind: "wsl", distro: draft.distro.trim() } : "Name the WSL distribution.";
    case "ssh":
      return draft.host.trim() ? { kind: "ssh", host: draft.host.trim() } : "Name the SSH host.";
  }
}

/** Whether a draft's folders are paths inside the runtime rather than on this machine. */
export const isRemote = (draft: RuntimeDraft) =>
  draft.kind === "wsl" || draft.kind === "ssh" || (draft.kind === "docker" && draft.container.trim() !== "");

/** Whether two runtimes are the same. */
export const sameRuntime = (a: EnvironmentRuntime | undefined, b: RuntimeDraft) =>
  JSON.stringify(draftOf(a)) === JSON.stringify(b);

export function EnvironmentRuntimeFields({
  draft,
  onChange,
  projectWorktrees,
  onProjectWorktrees,
  worktreeDir,
  onWorktreeDir,
  inheritedWorktreePath,
  disabled,
  fixedLocal = false,
  testBlocked,
  onTest,
}: {
  draft: RuntimeDraft;
  onChange: (draft: RuntimeDraft) => void;
  /** Whether sessions also get the git worktrees of the folders' repositories. */
  projectWorktrees: boolean;
  onProjectWorktrees: (on: boolean) => void;
  /** This environment's override of where its sessions' git worktrees go; empty uses Settings → Worktrees. */
  worktreeDir: string;
  onWorktreeDir: (dir: string) => void;
  /** Where worktrees go without the override (`worktrees.location`), for the placeholder; null while unknown. */
  inheritedWorktreePath?: string | null;
  disabled?: boolean;
  /** The runtime cannot be chosen: it is this machine (the built-in Home environment). */
  fixedLocal?: boolean;
  /** Why Test cannot run now (unsaved changes, no environment yet), if it cannot. */
  testBlocked?: string | null;
  onTest: () => Promise<RuntimeTestResult>;
}) {
  const [result, setResult] = useState<RuntimeTestResult | null>(null);
  const remoteNotice = remoteWorktreeNotice(isRemote(draft), worktreeDir);
  const [testing, setTesting] = useState(false);
  const field = (key: keyof Omit<RuntimeDraft, "kind">, label: string, placeholder: string) => (
    <Field label={label}>
      <input
        type="text"
        value={draft[key]}
        placeholder={placeholder}
        disabled={disabled}
        onChange={(event) => {
          setResult(null);
          onChange({ ...draft, [key]: event.target.value });
        }}
      />
    </Field>
  );

  return (
    <>
      {fixedLocal ? (
        <Row label="Runtime" description="Where this environment's tools run.">
          <span className="muted">This machine</span>
        </Row>
      ) : (
        <Field label="Runtime" hint="Where this environment's tools run.">
          <Select
            value={draft.kind}
            disabled={disabled}
            options={KINDS}
            onChange={(kind) => {
              setResult(null);
              onChange({ ...draft, kind: kind as Kind });
            }}
          />
        </Field>
      )}
      {draft.kind === "docker" && (
        <>
          {field("image", "Image", "ubuntu:24.04")}
          {field("container", "Running container (optional)", "my-dev-container")}
        </>
      )}
      {draft.kind === "wsl" && field("distro", "Distribution", "Ubuntu")}
      {draft.kind === "ssh" && field("host", "Host", "devbox or me@host:22")}
      {draft.kind !== "local" && (
        <p className="muted environment-hint">
          {isRemote(draft)
            ? "Folders are paths inside the runtime, such as /home/me/project."
            : "Each command runs in a fresh container with the folders mounted."}
        </p>
      )}
      <Row label="Test runtime" description="Check that the saved runtime can be reached.">
        <button
          type="button"
          disabled={disabled || testing || !!testBlocked}
          title={testBlocked ?? "Check that the runtime can be reached"}
          onClick={async () => {
            setTesting(true);
            try {
              setResult(await onTest());
            } catch (error) {
              setResult({
                ok: false,
                message: error instanceof Error ? error.message : String(error),
              });
            } finally {
              setTesting(false);
            }
          }}
        >
          {testing ? "Testing…" : "Test"}
        </button>
      </Row>
      {result && <Notice tone={result.ok ? "ok" : "danger"}>{result.message}</Notice>}
      <Row label={WORKTREE_LABELS.projectWorktrees} description={WORKTREE_LABELS.projectWorktreesHint}>
        <Switch
          label={WORKTREE_LABELS.projectWorktrees}
          checked={projectWorktrees}
          disabled={disabled || isRemote(draft)}
          onChange={onProjectWorktrees}
        />
      </Row>
      <Field label={WORKTREE_LABELS.override} hint={WORKTREE_LABELS.overrideHint}>
        <input
          type="text"
          aria-label={WORKTREE_LABELS.override}
          value={worktreeDir}
          placeholder={worktreeOverridePlaceholder(inheritedWorktreePath)}
          disabled={disabled || (isRemote(draft) && !worktreeDir)}
          onChange={(event) => onWorktreeDir(event.target.value)}
        />
      </Field>
      {remoteNotice && <Notice tone="warn">{remoteNotice}</Notice>}
    </>
  );
}
