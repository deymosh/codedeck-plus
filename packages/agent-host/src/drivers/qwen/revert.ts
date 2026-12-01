/**
 * Taking a Qwen Code conversation back to before one of its prompts, in
 * place, with Qwen's own extension methods:
 *
 * - `qwen/status/session/turn_index` names each turn and its prompt (the
 *   mapping the fork reads, fork.ts).
 * - `qwen/control/session/rewind {sessionId, promptId, rewindFiles}` drops
 *   that prompt and every turn after it from the conversation — the model
 *   no longer sees them, in this process and in a later resume — and, with
 *   `rewindFiles: true`, restores the files Qwen Code's own file tools
 *   changed since. A prompt is named by its snapshot's `promptId`
 *   (`<sessionId>########<turn>`); a `targetTurnIndex` alone would cut the
 *   conversation but restore no file. It answers the files it restored and
 *   the ones it could not. A turn that runs, a prompt that is not there and
 *   a target Qwen Code cannot rewind to (a compacted turn) are refused.
 *
 * Qwen Code's file history covers its edit tools, not what a shell command
 * changed: `supports.revertShell` is therefore false.
 *
 * One rewind restores only from the snapshots of the prompts it keeps: it
 * drops the later turns' snapshots before applying the target one, so a file
 * that a later turn created for the first time would stay on disk. The driver
 * therefore rewinds turn by turn, from the latest prompt back to the target,
 * one promptId each: every turn's own snapshot is applied while it is still
 * there, and the union of the answers is what the bridge is told. A file a
 * later turn merely edited is restored by the target's snapshot anyway; the
 * walk is what also removes the files it created. It costs one rewind request
 * per prompt from the target to the end of the conversation.
 *
 * The rewind rewrites the conversation's own record, so a resume continues
 * from the cut, and the session keeps its id.
 */
import { AcpRequestError } from '../../acp/acp';
import { revertPointMissing } from '../../sdk/fork';
import type { RevertPoint } from '../../sdk/types';
import { labelIsPrompt, turnsOf } from './fork';

export const REWIND_METHOD = 'qwen/control/session/rewind';

type Ext = (method: string, params: Record<string, unknown>) => Promise<unknown>;

/** The error a revert fails with when Qwen Code's own refusal is not about
 *  the prompt being gone. */
function rewindRefused(reason: string): string {
  return `Could not revert: Qwen Code did not rewind the conversation (${reason}).`;
}

/** The errorKind Qwen Code tags a refusal with, when it has one. */
function errorKindOf(error: unknown): string | undefined {
  if (!(error instanceof AcpRequestError)) return undefined;
  const kind = (error.data as { errorKind?: unknown } | undefined)?.errorKind;
  return typeof kind === 'string' ? kind : undefined;
}

/** The prompt's snapshot id, as the turn that carries it reports. */
function snapshotIdOf(turn: { promptId?: string; historyPromptId?: string }): string | undefined {
  for (const id of [turn.promptId, turn.historyPromptId]) {
    if (typeof id === 'string' && id !== '') return id;
  }
  return undefined;
}

/**
 * Rewind the conversation `sessionId` runs in (in project directory `cwd`,
 * where its transcript lives) to before `point`, restoring the files Qwen
 * Code's edit tools changed since. Resolves with those files and the ones
 * Qwen Code reported it could not restore; rejects with a person-readable
 * reason when Qwen Code did not rewind at all.
 */
export async function qwenRewind(
  ext: Ext,
  sessionId: string,
  cwd: string,
  point: RevertPoint,
): Promise<{ files: string[]; failed: string[] }> {
  const turns = await turnsOf(ext, sessionId, cwd);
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
  if (at < 0) throw new Error(revertPointMissing(point));
  // Every prompt turn from the target to the end, named by the snapshot id a
  // rewind takes. The target must have one, or there is no way to name the
  // cut to Qwen Code; a later turn without one changed no file its history
  // recorded, so it is skipped.
  const targetId = snapshotIdOf(turns[at]!);
  if (targetId === undefined) throw new Error(revertPointMissing(point));
  const targets: string[] = [targetId];
  for (let i = at + 1; i < turns.length; i += 1) {
    const turn = turns[i]!;
    if (turn.kind !== 'prompt' || turn.label === undefined) continue;
    const id = snapshotIdOf(turn);
    if (id !== undefined) targets.push(id);
  }

  const files = new Set<string>();
  const failed: string[] = [];
  // Newest first: each rewind drops its prompt and everything after it, so
  // the prompt the next request names is the one that still survives.
  let done = 0;
  for (const promptId of [...targets].reverse()) {
    let rewind: { filesChanged?: unknown; filesFailed?: unknown } | null;
    try {
      rewind = (await ext(REWIND_METHOD, { sessionId, promptId, rewindFiles: true })) as {
        filesChanged?: unknown;
        filesFailed?: unknown;
      } | null;
    } catch (error) {
      const kind = errorKindOf(error);
      const why =
        kind === 'session_busy'
          ? 'Could not revert: Qwen Code is still working on a turn.'
          : kind === 'invalid_rewind_target'
            ? 'Could not revert: Qwen Code cannot rewind this conversation that far back — the turn may have been compacted.'
            : rewindRefused(error instanceof Error ? error.message : String(error));
      // The later prompts already rewound stay rewound — Qwen Code has no
      // undo — so the person is told the conversation is no longer what the
      // transcript shows, and how to make them agree.
      if (done > 0) {
        throw new Error(
          `${why} Qwen Code had already taken back the ${done} later prompt${done === 1 ? '' : 's'} and the files they changed; ` +
            'revert to the earliest of them to match.',
        );
      }
      throw new Error(why);
    }
    done += 1;
    for (const file of pathsOf(rewind?.filesChanged)) files.add(file);
    failed.push(...pathsOf(rewind?.filesFailed));
  }
  return { files: [...files], failed };
}

function pathsOf(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((file): file is string => typeof file === 'string') : [];
}
