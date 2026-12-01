/**
 * Finding the prompt a fork cuts at (or a revert goes back to), in an
 * agent's own list of the conversation's user messages.
 *
 * The bridge names the prompt by what the user typed and by how many
 * identical prompts come before it (`ForkPoint`); the agent's message may
 * carry more than the typed text — the bridge appends its request for the
 * session's topic to the first prompt, after a blank line — so a message is
 * the prompt when, trimmed, it is the text or the text followed by that.
 */
import type { ForkPoint, RevertPoint } from './types';

/** What starts the bridge's own addition to a prompt. */
const BRIDGE_ADDITION = '\n\n<!--';

/** Whether `message` is the prompt the user sent as `text`. */
export function isForkPrompt(message: string, text: string): boolean {
  const typed = text.trim();
  const held = message.trim();
  return held === typed || held.startsWith(`${typed}${BRIDGE_ADDITION}`);
}

/**
 * The index in `messages` of the prompt `point` names, or -1. `textOf`
 * reads a message's text; one that is not a user prompt (or has no text)
 * returns undefined and is skipped.
 */
export function findForkPrompt<T>(messages: readonly T[], textOf: (message: T) => string | undefined, point: RevertPoint): number {
  let seen = 0;
  for (let i = 0; i < messages.length; i += 1) {
    const text = textOf(messages[i] as T);
    if (text === undefined || !isForkPrompt(text, point.text)) continue;
    if (seen === point.occurrence) return i;
    seen += 1;
  }
  return -1;
}

/** The error a session ends with when the prompt is not in the conversation. */
export function forkPointMissing(point: ForkPoint): string {
  return `Could not fork: the conversation has no message "${shown(point)}" to fork from.`;
}

/** The error a revert fails with when the prompt is not in the conversation. */
export function revertPointMissing(point: RevertPoint): string {
  return `Could not revert: the conversation has no message "${shown(point)}" to go back to.`;
}

function shown(point: RevertPoint): string {
  const text = point.text.trim().replace(/\s+/g, ' ');
  return text.length > 60 ? `${text.slice(0, 60)}…` : text;
}
