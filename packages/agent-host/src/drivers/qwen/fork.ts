/**
 * A copy of a Qwen Code conversation cut before one of its prompts, made
 * with Qwen's own extension methods (verified live on 0.28.7):
 *
 * - `qwen/status/session/turn_index` lists a conversation's turns, oldest
 *   first, each with its `turnId` (the user record), its `kind` and a
 *   `label`: the prompt with its whitespace compacted, cut to 160 code
 *   points with a trailing `…`. It reads the file, so the conversation need
 *   not be loaded — from the project of the `cwd` it is given, else of the
 *   process's own directory (which for the driver is Qwen's home). A page holds the LAST `limit` turns; earlier ones are
 *   asked for with the page's `snapshot` and a `start`.
 * - `qwen/status/session/message_groups` lists each turn's records (the
 *   group's `id` is its `turnId`); the conversation must be loaded in the
 *   process.
 * - `qwen/control/session/branch {sessionId, atRecordId}` writes a new
 *   conversation that ends ON that record and answers `newSessionId`. Only a
 *   turn's checkpoint record is a point it takes (`branch_point_invalid`
 *   otherwise — a user or assistant record is refused), the source must be
 *   loaded and idle, and the source is left as it was.
 *
 * The record a turn ends on is not named anywhere a later reader sees (only
 * the `session/prompt` answer of that turn carries it), so the copy is cut
 * at the last record of the previous turn that Qwen takes as a point.
 */
import { AcpRequestError } from '../../acp/acp';
import { forkPointMissing } from '../../sdk/fork';
import type { ForkPoint } from '../../sdk/types';

export const TURN_INDEX_METHOD = 'qwen/status/session/turn_index';
export const MESSAGE_GROUPS_METHOD = 'qwen/status/session/message_groups';
export const BRANCH_METHOD = 'qwen/control/session/branch';

/** The most turns one `turn_index` page holds. */
const TURN_PAGE = 500;
/** How long Qwen's labels are, in code points, before they are cut. */
const LABEL_MAX = 160;

type Ext = (method: string, params: Record<string, unknown>) => Promise<unknown>;

/** One turn of Qwen Code's index, as the fork and the rewind both read it.
 *  `promptId` (or, on some sessions, `historyPromptId`) is the snapshot id a
 *  rewind names; it is absent on a turn that has no rewindable snapshot. */
export interface Turn {
  turnId: string;
  kind?: string;
  label?: string;
  promptId?: string;
  historyPromptId?: string;
}

/** Whether Qwen's `label` of a turn is the prompt the user sent as `text`
 *  — compacted and cut as Qwen cuts it; the bridge's request after the
 *  first prompt is part of what Qwen holds. */
export function labelIsPrompt(label: string, text: string): boolean {
  const compact = (value: string) => value.replace(/\s+/gu, ' ').trim();
  const typed = compact(text);
  if (label === typed || label.startsWith(`${typed} <!--`)) return true;
  // A label cut short is all that is known of a long prompt.
  if (Array.from(label).length === LABEL_MAX && label.endsWith('…')) {
    const head = label.slice(0, -1);
    return typed.startsWith(head) || `${typed} <!--`.startsWith(head);
  }
  return false;
}

export async function turnsOf(ext: Ext, sessionId: string, cwd: string): Promise<Turn[]> {
  type Page = { turns?: Turn[]; snapshot?: string; start?: number; totalTurns?: number };
  const last = ((await ext(TURN_INDEX_METHOD, { sessionId, cwd, limit: TURN_PAGE })) ?? {}) as Page;
  const total = last.totalTurns ?? last.turns?.length ?? 0;
  if ((last.start ?? 0) === 0 || last.snapshot === undefined) return last.turns ?? [];
  const turns: Turn[] = [];
  while (turns.length < total) {
    const page = ((await ext(TURN_INDEX_METHOD, { sessionId, cwd, snapshot: last.snapshot, start: turns.length, limit: TURN_PAGE })) ?? {}) as Page;
    if (!page.turns?.length) break;
    turns.push(...page.turns);
  }
  return turns;
}

/** A refusal meaning the conversation is not loaded in this process. */
function notLoaded(error: unknown): boolean {
  if (!(error instanceof AcpRequestError)) return false;
  const kind = (error.data as { errorKind?: unknown } | undefined)?.errorKind;
  return kind === 'session_not_found' || error.code === -32002 || error.code === -32004;
}

/**
 * The copy's id, or null when the prompt is the conversation's first, which
 * leaves nothing to copy. `load` opens the source in the process, for a
 * source that is not open there already.
 */
export async function qwenForkCopy(ext: Ext, load: () => Promise<void>, point: ForkPoint, cwd: string): Promise<string | null> {
  const turns = await turnsOf(ext, point.from, cwd);
  let seen = 0;
  let at = -1;
  for (let i = 0; i < turns.length; i += 1) {
    const turn = turns[i]!;
    if (turn.kind !== 'prompt' || turn.label === undefined || !labelIsPrompt(turn.label, point.text)) continue;
    if (seen === point.occurrence) {
      at = i;
      break;
    }
    seen += 1;
  }
  if (at < 0) throw new Error(forkPointMissing(point));
  if (at === 0) return null;
  const previous = turns[at - 1]!.turnId;

  const groupsOf = async () => ((await ext(MESSAGE_GROUPS_METHOD, { sessionId: point.from, cwd })) ?? {}) as { groups?: Array<{ id: string; recordIds?: string[] }> };
  let groups;
  try {
    groups = await groupsOf();
  } catch (error) {
    if (!notLoaded(error)) throw error;
    await load();
    groups = await groupsOf();
  }
  const records = groups.groups?.find((g) => g.id === previous)?.recordIds ?? [];
  for (const record of [...records].reverse()) {
    try {
      const branched = (await ext(BRANCH_METHOD, { sessionId: point.from, cwd, atRecordId: record })) as { newSessionId?: unknown } | null;
      if (typeof branched?.newSessionId === 'string' && branched.newSessionId !== '') return branched.newSessionId;
      throw new Error('Could not fork: Qwen Code did not say which conversation the copy is.');
    } catch (error) {
      const kind = error instanceof AcpRequestError ? (error.data as { errorKind?: unknown } | undefined)?.errorKind : undefined;
      if (kind !== 'branch_point_invalid') throw error;
    }
  }
  throw new Error('Could not fork: Qwen Code has no point to cut the conversation at before that message.');
}
