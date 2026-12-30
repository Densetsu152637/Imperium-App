// The dialogs over the workspace: merging a branch, the tour and its tips, moving or deleting a
// session, the model picker, browser and configuration, and an environment's window.

import { useEffect } from "react";

import { sessionTitle } from "@imperium/client";
import { focusHomeWhenLost } from "@imperium/ui";

import { isAttachedDaemon, userCaller, wideningCaller } from "../../daemon/userCall";
import { environmentById } from "../../environments/byId";
import { EnvironmentWindow } from "../../environments/EnvironmentWindow";
import { ModelBrowser } from "../../models/browser/ModelBrowser";
import { ModelConfigDialog } from "../../models/ModelConfigDialog";
import { CloudModelPicker } from "../../panels/CloudModelPicker";
import { DeleteSessionDialog } from "../../panels/DeleteSessionDialog";
import { MoveSessionDialog } from "../../panels/MoveSessionDialog";
import { projectOf, sortEnvironments } from "../../panels/NavigationPanels";
import { MergeDialog } from "../../sessions/MergeDialog";
import { focusRow, moveTargets } from "../../sessions/moveSession";
import { ForkDialog, ImportDialog, ShareDialog } from "../../sessions/SharingDialog";
import { FirstUseTips } from "../../tour/FirstUseTips";
import { Tour } from "../../tour/Tour";
import { daemonKey } from "../../shared/ConnectionBanner";
import type { AppModel } from "../useAppModel";

/** What the dialogs take of the window. */
export type DialogsProps = { app: Pick<AppModel, "state" | "link" | "workspace" | "actions" | "tour" | "approvalsWaiting"> };

/** Asks where a session goes, while a move is asked for and the session still exists. */
function MoveDialog({ app }: DialogsProps) {
  const { client, store, envs, overlays, setProjectOpen } = app.state;
  const { moving, setMoving } = overlays;
  const session = moving && store.sessions[moving.sessionId];
  if (!moving || moving.client !== client || !session) return null;
  const { sessionId, to } = moving;
  return (
    <MoveSessionDialog
      key={sessionId}
      title={sessionTitle(session)}
      targets={moveTargets(sortEnvironments(envs.environments), projectOf(session, envs.environments))}
      initial={to}
      onMove={async (project, accepted) => {
        const result = await app.actions.moveToProject(sessionId, project, accepted);
        if (result.moved && isAttachedDaemon(moving.client)) setProjectOpen(project, true);
        return result;
      }}
      onGone={() => { if (isAttachedDaemon(moving.client)) focusRow(sessionId); }}
      onClose={() => setMoving((now) => now === moving ? null : now)}
    />
  );
}

/** The share, import or fork dialog, while one is asked for on the connected daemon. */
function SharingDialogs({ app }: DialogsProps) {
  const { client, store, envs, overlays } = app.state;
  const { sharing, setSharing } = overlays;
  if (!sharing || sharing.client !== client) return null;
  const session = store.sessions[sharing.sessionId];
  const close = () => setSharing(null);
  const call = <Result,>(method: string, params: unknown) => wideningCaller(sharing.client).call<Result>(method, params);
  const remote = sharing.client.daemon?.server === true;
  // A server's files are not this computer's, so a bundle cannot be picked for it here.
  if (sharing.kind === "import") return remote ? null : <ImportDialog call={call} onClose={close} />;
  if (!session) return null;
  if (sharing.kind === "share") {
    return <ShareDialog key={sharing.sessionId} title={sessionTitle(session)} sessionId={sharing.sessionId} remote={remote} call={call} onClose={close} />;
  }
  return (
    <ForkDialog
      key={sharing.sessionId}
      title={sessionTitle(session)}
      environments={sortEnvironments(envs.environments)}
      onFork={(environmentId, repositories) => app.actions.forkImported(sharing.sessionId, environmentId, repositories)}
      onClose={close}
    />
  );
}

/** The merge dialog, the tour and its tips, and the move and delete confirmations. */
export function SessionDialogs({ app }: DialogsProps) {
  const { state, actions, approvalsWaiting } = app;
  const { isDetached, client } = state;
  const { sessions } = state.store;
  const { settings, changeSettings } = state.settingsModel;
  const { deleting, setDeleting, setMoving } = state.overlays;
  const { merging, setMerging, runMerge, eraseAsked } = actions;
  const { touring, tourAuto, endTour } = app.tour;
  useEffect(() => {
    setMerging((now) => now?.client === client ? now : null);
    setMoving((now) => now?.client === client ? now : null);
  }, [client, setMerging, setMoving]);
  return (
    <>
      {merging && merging.client === client && sessions[merging.branch] && (
        <MergeDialog
          key={merging.branch}
          branchTitle={sessionTitle(sessions[merging.branch])}
          result={merging.result}
          error={merging.error}
          busy={merging.busy}
          onMerge={runMerge}
          onClose={() => setMerging((now) => now === merging ? null : now)}
        />
      )}
      {/* Tips point at features in use, so none shows over a window whose daemon is away (F-13). */}
      {!touring && !isDetached && client && <FirstUseTips settings={settings} changeSettings={changeSettings} />}
      {touring && <Tour client={state.client} firstRun={tourAuto} hold={approvalsWaiting && tourAuto} onEnd={endTour} />}
      <MoveDialog app={app} />
      <SharingDialogs app={app} />
      {state.client && state.client.daemon?.server !== true && deleting && sessions[deleting] && (
        <DeleteSessionDialog
          key={deleting}
          title={sessionTitle(sessions[deleting])}
          archived={!!sessions[deleting].summary.archived}
          onConfirm={eraseAsked}
          onClose={() => setDeleting(null)}
        />
      )}
    </>
  );
}

/** The Imperium Cloud model picker, the model browser and the model configuration dialog. */
export function ModelDialogs({ app }: DialogsProps) {
  const { client } = app.state;
  const { cloudCall } = app.link;
  const { localModels, setLocalModels } = app.state.data;
  const { refreshModels, refreshModelTable } = app.workspace;
  const { cloudPicker, setCloudPicker, showModelBrowser, setShowModelBrowser, modelDialog, setModelDialog, setLocalPageOpen, openLocalModels } = app.state.overlays;
  return (
    <>
      {cloudPicker && cloudCall && client?.daemon?.server !== true && (
        <CloudModelPicker
          call={cloudCall}
          callAsUser={(method, params) => userCaller.call(method, params ?? {})}
          onClose={() => setCloudPicker(false)}
          onAdded={refreshModels}
        />
      )}
      {showModelBrowser && (
        <ModelBrowser
          key={daemonKey(app.state.status)}
          client={client}
          listing={localModels}
          onClose={() => setShowModelBrowser(false)}
          onLocalChanged={refreshModels}
          onOpenLocalModels={() => {
            setShowModelBrowser(false);
            openLocalModels();
          }}
        />
      )}
      {modelDialog && (
        <ModelConfigDialog
          key={daemonKey(app.state.status)}
          client={client}
          target={modelDialog}
          onClose={() => setModelDialog(null)}
          onSaved={refreshModels}
          listing={localModels}
          onRefreshLocal={refreshModels}
          onListing={(next) => {
            setLocalModels(next);
            // The model table shows local rows as off or on with the switches.
            refreshModelTable();
          }}
          onOpenBrowser={() => {
            setModelDialog(null);
            setShowModelBrowser(true);
          }}
          onLocalPage={setLocalPageOpen}
        />
      )}
    </>
  );
}

/** The window that makes or edits an environment, while one is asked for and still exists. */
export function EnvironmentDialog({ app }: DialogsProps) {
  const { client } = app.state;
  const { environments, setEnvironments, setEnvId } = app.state.envs;
  const { envWindow, setEnvWindow, setSettingsRequest, setShowSettings } = app.state.overlays;
  const { replaceEnvironment, showEnvironment } = app.workspace;
  if (!envWindow || !(envWindow.id === null || environments.some((env) => env.id === envWindow.id))) return null;
  return (
    <EnvironmentWindow
      key={`${daemonKey(app.state.status)}:${envWindow.id ?? "new"}`}
      environment={environmentById(environments, envWindow.id)}
      client={client}
      confirmDelete={envWindow.confirmDelete}
      section={envWindow.section}
      agentId={envWindow.agentId}
      sessionOf={(id) => app.state.store.allSessions.find((session) => session.summary.session_id === id)}
      onSaved={(env) => {
        const isNew = !environments.some((e) => e.id === env.id);
        replaceEnvironment(env);
        if (isNew) showEnvironment(env.id);
      }}
      onDeleted={(id) => {
        setEnvironments((all) => all.filter((env) => env.id !== id));
        setEnvId((current) => (current === id ? null : current));
      }}
      onClose={() => {
        setEnvWindow(null);
        // A resize can fold Projects while the dialog is open. Its menu button is still
        // mounted but cannot take focus, so recover on the next frame if focus was lost.
        focusHomeWhenLost(0);
      }}
      onOpenSession={app.actions.selectSession}
      onOpenSettings={() => {
        setSettingsRequest({ section: "config:agents" });
        setShowSettings(true);
      }}
    />
  );
}
