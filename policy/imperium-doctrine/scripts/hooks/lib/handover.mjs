// The hand-over of unfinished work (templates/handover.schema.json, doctrine-handover/1). Advisory: the result gate
// names what is missing once, and a resent report passes unchanged.
import path from 'node:path';
import { pluginRoot, readJsonFile } from './hook-io.mjs';
import { validate } from './json-schema.mjs';

export const HANDOVER_MAX_CHARS = 8000;
const MAX_NOTES = 8;

/** The hand-over schema object, or null when it cannot be read. */
export function loadHandoverSchema(env = process.env) {
  const schema = readJsonFile(path.join(pluginRoot(env), 'templates', 'handover.schema.json'));
  return schema && typeof schema === 'object' ? schema : null;
}

/**
 * What a successor would miss in a result's hand-over: a list of short notes, [] when there is nothing to say.
 * A blocked result without a hand-over is noted; a ready one needs none. Never throws on odd input.
 */
export function handoverNotes(result, env = process.env) {
  const h = result?.handover;
  if (h === undefined) {
    return result?.status === 'blocked' ? ['the result is blocked and has no "handover", so a successor starts from nothing'] : [];
  }
  const schema = loadHandoverSchema(env);
  if (!schema) return [];
  const notes = validate(schema, h).errors.map((e) => `handover${e.replace(/^\$/, '')}`);
  const size = JSON.stringify(h).length;
  if (size > HANDOVER_MAX_CHARS) notes.push(`handover is ${size} characters (keep it under ${HANDOVER_MAX_CHARS}; shrink finished items to one line)`);
  return notes.length > MAX_NOTES ? [...notes.slice(0, MAX_NOTES), `and ${notes.length - MAX_NOTES} more`] : notes;
}

/** The message that asks a leaf, once, to complete its hand-over. */
export function handoverReason(notes) {
  return (
    `Your result is accepted as it is if you resend it unchanged, but a successor would lack facts: ${notes.join('; ')}. ` +
    'Fill them under templates/handover.md ("handover" in the result block, with the part for your profile), then hand back again.'
  );
}
