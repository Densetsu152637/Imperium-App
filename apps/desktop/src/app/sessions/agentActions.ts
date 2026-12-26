// What the user asks of the open session's subagents: open one's log, message it, change what
// waits for it, cancel or resume it, keep it as a knowledge agent, and ask it a question.

import type {
  Attachment,
  SendMode,
  SessionAgentAskParams,
  SessionAgentCancelParams,
  SessionAgentKnowledgeParams,
  SessionAgentResumeParams,
  SessionSendParams,
} from "@imperium/protocol";
import { agentDelivery, finishedMeanwhile, followUpText } from "@imperium/client";

import { queueParams, type QueueChange } from "../../sessions/queue";
import { notConnected, turnCaller, type SessionCtx } from "./context";

/** Reports a failed agent call under `title` and passes the rejection on to the caller. */
const reported = (ctx: SessionCtx, title: string) => (error: unknown) => {
  ctx.report(error, title);
  throw error;
};

/** Opens a subagent's log in the main panel (`null`: back to the session's transcript). */
export const showAgent = (ctx: SessionCtx) => (agentId: string | null) =>
  ctx.setAgentView(agentId && ctx.selected ? { sessionId: ctx.selected, agentId } : null);

/** Gives a finished subagent a follow-up; it reports through `task_resumed` and `task_finished`. */
export const resumeAgent = (ctx: SessionCtx) => (agentId: string, text: string): Promise<unknown> => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.reject(notConnected());
  const params: SessionAgentResumeParams = { session_id: selected, agent_id: agentId, text };
  return turnCaller(ctx, params.session_id, client).call("session.agent_resume", params).catch(reported(ctx, "Could not resume the agent"));
};

/**
 * Messages a subagent from its view. While it runs this is `session.send` with its
 * `agent_id`: queued for its next turn, or steering its running turn, as for the root. A
 * finished or paused subagent gets the message as a follow-up (`session.agent_resume`); so
 * does one that finished between the click and the call.
 */
export const sendToAgent = (ctx: SessionCtx) =>
  async (agentId: string, text: string, mode: SendMode, attachments: Attachment[]): Promise<boolean> => {
    const { client, selected } = ctx;
    if (!client || !selected) return false;
    const task = ctx.sessionsRef.current[selected]?.tasks[agentId];
    if (!task) return false;
    const followUp = () => resumeAgent(ctx)(agentId, followUpText(text, attachments)).then(() => true, () => false);
    const delivery = agentDelivery(task.status, mode);
    if (delivery.kind === "resume") return followUp();
    const params: SessionSendParams = {
      session_id: selected,
      text,
      mode: delivery.mode,
      agent_id: agentId,
      typed: true,
      ...(attachments.length > 0 ? { attachments } : {}),
    };
    try {
      await turnCaller(ctx, selected, client).call("session.send", params);
      return true;
    } catch (error) {
      if (finishedMeanwhile(error)) return followUp();
      ctx.report(error, "Could not send the message to the agent");
      return false;
    }
  };

/** Edits, removes, or steers a message waiting for a running subagent. */
export const changeAgentQueued = (ctx: SessionCtx) => (agentId: string, id: string, change: QueueChange) => {
  const { client, selected } = ctx;
  if (!client || !selected) return;
  turnCaller(ctx, selected, client)
    .call("session.queue", queueParams(selected, id, change, agentId))
    .catch(ctx.fail("Could not change the agent's queued message"));
};

/** Ends a paused subagent without resuming it; it reports through `task_finished`. */
export const cancelAgent = (ctx: SessionCtx) => (agentId: string): Promise<unknown> => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.reject(notConnected());
  const params: SessionAgentCancelParams = { session_id: selected, agent_id: agentId };
  return client.call("session.agent_cancel", params).catch(reported(ctx, "Could not cancel the agent"));
};

/** Keeps a finished subagent as a knowledge agent, or (`topic` null) retires one. */
export const keepAgent = (ctx: SessionCtx) => (agentId: string, topic: string | null): Promise<unknown> => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.reject(notConnected());
  const params: SessionAgentKnowledgeParams =
    topic === null ? { session_id: selected, agent_id: agentId, retire: true } : { session_id: selected, agent_id: agentId, topic, retire: false };
  return client.call("session.agent_knowledge", params).catch(reported(ctx, "Could not update the knowledge agent"));
};

/** Asks a knowledge agent a question as the user; the question and its answer arrive as events. */
export const askAgent = (ctx: SessionCtx) => (agentId: string, question: string): Promise<unknown> => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.reject(notConnected());
  const params: SessionAgentAskParams = { session_id: selected, agent_id: agentId, question };
  return turnCaller(ctx, params.session_id, client).call("session.agent_ask", params).catch(reported(ctx, "Could not ask the agent"));
};
