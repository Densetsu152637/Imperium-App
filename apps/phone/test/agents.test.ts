import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { AgentList, Answer, askAgent, knowledgeCards } from "../src/views/Agents.tsx";

const card = {
  agent_id: "k",
  topic: "Parser",
  status: "ready",
  questions: 3,
  sources: [{ kind: "file", target: "src/parse.rs" }],
  more_sources: 0,
  untrusted: { web: true, tools: false },
};
const list = (drive: boolean) =>
  renderToStaticMarkup(createElement(AgentList, { cards: [card] as never, drive: drive ? { sessionId: "s", client: {} as never } : null }));

test("knowledge agents show topic, status, question count and sources", () => {
  const html = list(false);
  for (const text of ["Parser", "ready", "3 questions", "src/parse.rs", "Untrusted"]) assert.ok(html.includes(text), text);
  assert.equal(knowledgeCards([{ knowledge: card }, {}] as never).length, 1);
});

test("only a phone that may drive the session gets an Ask box", () => {
  assert.doesNotMatch(list(false), /aria-label="Question"/);
  assert.match(list(true), /aria-label="Question"/);
});

test("a question is sent with its long wait, and an unanswered one says why", async () => {
  const calls: unknown[] = [];
  const client = { call: async (...args: unknown[]) => calls.push(args) };
  await askAgent(client as never, "s", "k", "why?");
  assert.deepEqual(calls, [["session.agent_ask", { session_id: "s", agent_id: "k", question: "why?", timeout_s: 120 }]]);
  const html = renderToStaticMarkup(
    createElement(Answer, { result: { question_id: "q", outcome: "refused", answer: "<img src=x>", degraded: false, untrusted_web: false, untrusted_tools: false } }),
  );
  assert.match(html, /refused the question/);
  assert.doesNotMatch(html, /<img/);
});
