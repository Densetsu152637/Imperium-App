import { parentPort, workerData } from 'node:worker_threads';
import { shellGuard } from './shell-guard.mjs';

// A failed query counts as "nothing to protect". This margin ends a query cut short by the deadline after that
// deadline, so the wrapper has already ruled out the answer it would lead to.
const PAST_DEADLINE_MS = 50;
const { event, cutoffNs } = workerData;
const queryBudget = () => Math.max(0, Math.ceil(Number(cutoffNs - process.hrtime.bigint()) / 1e6)) + PAST_DEADLINE_MS;

parentPort.postMessage(shellGuard({ ...event, queryBudget }));
