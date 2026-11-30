/**
 * Finding the prompt a fork cuts at, in an agent's own list of the
 * conversation's user messages.
 *
 * The bridge names the prompt by what the user typed and by how many
 * identical prompts come before it (`ForkPoint`); the agent's message may
 * carry more than the typed text — the bridge appends its request for the
 * session's topic to the first prompt, after a blank line — so a message is
 * the prompt when, trimmed, it is the text or the text followed by that.
 */
import type { ForkPoint } from './types';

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
export function findForkPrompt<T>(messages: readonly T[], textOf: (message: T) => string | undefined, point: ForkPoint): number {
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
  const shown = point.text.trim().replace(/\s+/g, ' ');
  const cut = shown.length > 60 ? `${shown.slice(0, 60)}…` : shown;
  return `Could not fork: the conversation has no message "${cut}" to fork from.`;
}
