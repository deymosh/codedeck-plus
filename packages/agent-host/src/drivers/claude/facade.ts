/**
 * The ONE seam between the Claude driver and `@anthropic-ai/claude-agent-sdk`.
 *
 * The rest of the driver programs against the narrow `SdkFacade` /
 * `SdkSessionHandle` interfaces defined here, so an SDK upgrade only ever
 * touches this file. Driver tests run against a scripted facade, and test
 * mode against `TestModeSdkFacade` — `RealSdkFacade` is deliberately NOT
 * unit-tested: it is kept so thin (pure API-shape adaptation, no business
 * logic) that its only meaningful test would be spawning a real Claude Code
 * subprocess.
 *
 * SDK type re-exports: modules that must speak SDK message shapes (the
 * adapter, the driver) import them from HERE, type-only, never from the SDK
 * package directly.
 */
import { deleteSession, forkSession, getSessionMessages, query } from '@anthropic-ai/claude-agent-sdk';
import { randomUUID } from 'node:crypto';
import * as fs from 'node:fs';
import * as os from 'node:os';
import * as path from 'node:path';
import { findInDirs, findOnPath, isFile } from '../../sdk/executable';
import type { HttpGet } from '../../sdk/net';
import { fetchProviderModels, type EndpointModel } from '../../sdk/providerModels';
import type {
  CanUseTool,
  Options,
  Query,
  RewindFilesResult as SdkRewindResult,
  SDKUserMessage,
  SessionMessage,
} from '@anthropic-ai/claude-agent-sdk';

/** A message of a stored conversation, as `getSessionMessages` reads it. */
export type SdkStoredMessage = Pick<SessionMessage, 'type' | 'uuid' | 'message' | 'parent_tool_use_id'>;

/** A session's permission mode — one of its agent's advertised mode ids
 *  (driver.ts). */
export type PermissionMode = string;
/** A session's reasoning-effort level — one of its agent's advertised effort
 *  ids (driver.ts); `auto` = the model default. */
export type EffortLevel = string;

type ClaudePermissionMode = 'default' | 'acceptEdits' | 'plan';

/** Narrow a tracked mode to what the Claude Code SDK accepts. Modes come from
 *  the Claude Code catalog, so anything else falls back to `default`. */
export function toClaudePermissionMode(mode: PermissionMode): ClaudePermissionMode {
  return mode === 'plan' || mode === 'acceptEdits' ? mode : 'default';
}

// --- Re-exported SDK types (type-only; the seam for everyone else) ---
export type {
  SDKMessage as SdkMessage,
  SDKAssistantMessage as SdkAssistantMessage,
  SDKUserMessage as SdkUserMessage,
  SDKResultMessage as SdkResultMessage,
  SDKResultError as SdkResultError,
  SDKSystemMessage as SdkSystemMessage,
  SDKAuthStatusMessage as SdkAuthStatusMessage,
  SDKSessionStateChangedMessage as SdkSessionStateChangedMessage,
  SDKPartialAssistantMessage as SdkPartialAssistantMessage,
  PermissionResult as SdkPermissionResult,
  PermissionUpdate as SdkPermissionUpdate,
  CanUseTool as SdkCanUseTool,
  RewindFilesResult as SdkRewindResult,
} from '@anthropic-ai/claude-agent-sdk';
import type { SDKMessage } from '@anthropic-ai/claude-agent-sdk';

/**
 * The model a plain (not provider-bound) session runs when the phone names
 * none — sent as `Options.model`, and reported as the agent's default model.
 * A full model id rather than an alias: Anthropic's API takes it directly,
 * and an LLM gateway routes it like any other id, where an alias would only
 * mean something to the CLI's own built-in table.
 *
 * Never sent as `Options.fallbackModel`: that makes the SDK silently resolve
 * a turn on another model whenever it decides the primary one is
 * "overloaded or unavailable", which the session only sees as an ordinary
 * `init.model` change — the failure that triggered the swap never surfaces,
 * and the phone cannot tell it from an intentional model choice. So
 * `buildQueryOptions` omits `fallbackModel` unless a caller explicitly opts
 * in with a string.
 */
export const DEFAULT_MODEL = 'claude-opus-5-5';

export interface SdkSessionOptions {
  /** Our session id — becomes the SDK sessionId (create) or is ignored when `resume` is set. */
  sessionId: string;
  cwd: string;
  permissionMode: PermissionMode;
  model?: string;
  /** Phone-level effort. Applied at query() construction (Options.effort takes
   *  the full set incl. 'max'); 'auto'/unset → omit → model default. */
  effortLevel?: EffortLevel;
  /** SDK session id to resume instead of creating a fresh session. */
  resume?: string;
  /**
   * With `resume`: only resume messages up to and including this chain
   * entry's `uuid` (`SDKAssistantMessage.uuid` or any later entry's). A
   * revert uses it to cut the conversation at the message before a prompt.
   * The cut is written into the transcript with the next turn, so a later
   * plain resume of the same id does not bring the dropped turns back; the
   * driver remembers the cut for a resume in between (see RevertCut).
   */
  resumeSessionAt?: string;
  canUseTool: CanUseTool;
  /** Explicit path to the `claude` executable (see resolveClaudeExecutable). */
  pathToClaudeCodeExecutable?: string;
  /**
   * Subprocess environment for the Claude Code CLI. The SDK REPLACES the
   * environment with this value (no merge) — callers must spread process.env
   * themselves. Used to feed phone-set credentials (ANTHROPIC_API_KEY /
   * GITHUB_TOKEN) into sessions (CDX-011; old bridge's buildSessionEnv).
   * Values are secrets: never log this object.
   */
  env?: Record<string, string>;
  /**
   * CDX-062 fallback model for Options.fallbackModel — undefined AND null both
   * OMIT the option (no automatic silent degrade; see
   * `DEFAULT_MODEL`'s doc comment for why). A caller that wants the
   * SDK's automatic-degrade-on-failure behavior can still opt in with an
   * explicit string; nothing does today.
   */
  fallbackModel?: string | null;
  /**
   * CDX-071: the custom provider profile this session is bound to, if any.
   * The EXPLICIT signal that replaces env sniffing — see
   * isProviderBoundSession. Purely declarative: buildQueryOptions never
   * forwards it to the SDK (the binding reaches the CLI as env).
   */
  providerId?: string;
}

/**
 * CDX-071: is this session bound to a custom AI provider, and therefore
 * disqualified from answering the machine-wide (Anthropic) model list?
 *
 * The pre-fix test was `!!opts.env?.ANTHROPIC_BASE_URL` — a reintroduction of
 * the CDX-022 bug it was written to avoid. `ANTHROPIC_BASE_URL` in the BRIDGE
 * OPERATOR'S own shell is a documented Claude Code setup (LLM gateway), and
 * every session inherits the operator's env whenever any credential is stored.
 * So on such a machine EVERY plain Anthropic session was flagged
 * provider-bound, every handle got filtered out of firstSupportedModels, and
 * the phone showed an empty model list — the exact CDX-022 device symptom.
 *
 * Both signals below are caller-supplied session options, never ambient env:
 * - `providerId` — the session's provider binding, the authoritative one;
 * - `fallbackModel === null` — already documented above as meaning exactly
 *   "provider-bound" (the Anthropic fallback constant is not a valid model at
 *   a custom provider). Kept as a second reading so the guard cannot regress
 *   while a caller still passes only the tri-state; it is not a fallback to
 *   env sniffing, just the other half of the same explicit contract.
 */
export function isProviderBoundSession(
  opts: Pick<SdkSessionOptions, 'providerId' | 'fallbackModel'>,
): boolean {
  return opts.providerId !== undefined || opts.fallbackModel === null;
}

export interface SdkContextUsage {
  /** 0–100, the same meter the Claude Code terminal shows. */
  percentage?: number;
  /** Real context-window size in tokens (honest denominator, incl. 1M beta). */
  contextWindow?: number;
  /** The whole answer, unchecked: what fills the window, part by part
   *  (`contextBreakdown` reads it). */
  details?: unknown;
}

/** One slash command as `query.supportedCommands()` lists it. */
export interface SdkSlashCommand {
  name: string;
  description?: string;
  argumentHint?: string;
}

/** One MCP server as `query.mcpServerStatus()` reports it. */
export interface SdkMcpServerStatus {
  name: string;
  status: string;
  error?: string;
  tools?: number;
}

export interface SdkSessionHandle {
  /** The session's message stream. Iterate exactly once. */
  messages(): AsyncIterable<SDKMessage>;
  /** Queue a user text message into the session's input channel. */
  pushInput(text: string): void;
  setPermissionMode(mode: PermissionMode): Promise<void>;
  setModel(model: string): Promise<void>;
  /** Mid-session effort change. SDK 0.3.220+ accepts session-scoped 'max'
   *  directly; 'auto' resets to the model default. */
  setEffort(level: EffortLevel): Promise<void>;
  /** Interrupt the current turn (Ctrl+C equivalent). */
  interrupt(): Promise<void>;
  /** `query.stopTask()`: stop one background task by its id. */
  stopTask(taskId: string): Promise<void>;
  /**
   * Cheap control-channel round-trip proving the CLI subprocess spawned and
   * responds, usable BEFORE any input. SDK 0.3.222 emits the `init` message
   * only after the FIRST streamed user message, so a freshly created idle
   * session never confirms via init alone — the runner flips pending→ready on
   * this probe instead (found on the real-socket rig, CDX-009 Phase 3d).
   * Resolves once the subprocess answers; rejects on spawn/startup failure.
   */
  probeReady(): Promise<void>;
  /** Feature-detected `query.getContextUsage()`. Null when unsupported/failed. */
  getContextUsage(): Promise<SdkContextUsage | null>;
  /** Feature-detected `query.supportedCommands()`: every slash command the
   *  session understands now — built in, the user's and the project's, and
   *  its plugins' (namespaced `plugin:command`). Null when unsupported/failed. */
  supportedCommands(): Promise<SdkSlashCommand[] | null>;
  /** Feature-detected `query.reloadPlugins()`: load the plugins as they are
   *  on disk now, so an install or a toggle reaches a running session. */
  reloadPlugins(): Promise<void>;
  /** Feature-detected `query.mcpServerStatus()`: every MCP server the
   *  session has and where it stands. Null when unsupported/failed. */
  mcpServerStatus(): Promise<SdkMcpServerStatus[] | null>;
  /** `query.toggleMcpServer()`. Rejects with the CLI's reason. */
  toggleMcpServer(name: string, enabled: boolean): Promise<void>;
  /**
   * `query.rewindFiles()`: restore the files the session's edits changed
   * since the user message `userMessageId`. A dry run answers which files
   * would change without touching them. Checkpoints exist only for a
   * conversation written with `enableFileCheckpointing` (every query here
   * enables it); one written without answers `canRewind: false` with the
   * reason, and a real rewind throws it.
   */
  rewindFiles(userMessageId: string, options?: { dryRun?: boolean }): Promise<SdkRewindResult>;
  /** Feature-detected experimental `/usage` snapshot (rate-limit windows).
   *  Raw SDK shape — normalization is the caller's job. Null when unsupported. */
  getUsageSnapshot(): Promise<unknown | null>;
  /** Close the input channel and abort the subprocess. Idempotent. */
  end(): Promise<void>;
}

export interface SdkModelDescriptor {
  id: string;
  label?: string;
  /** Who serves it: a router's channel (`OpenCode Go`), when the id names one. */
  provider?: string;
  /** The canonical model id an alias row resolves to (`opus` →
   *  `claude-opus-5-5`), when the CLI says. */
  resolvedModel?: string;
}

/** How to spawn a discovery session when no live session can answer the
 *  model list. */
export interface ModelDiscoveryOptions {
  pathToClaudeCodeExecutable?: string;
}

export interface SdkFacade {
  createSession(opts: SdkSessionOptions): SdkSessionHandle;
  /** Available models, via `query.supportedModels()` when the SDK offers it.
   *  With `discovery` set and no live session to ask, a throwaway session is
   *  spawned to answer (never given a prompt) and closed again. */
  supportedModels(discovery?: ModelDiscoveryOptions): Promise<SdkModelDescriptor[]>;
  /** Delete a conversation's transcript and its subagent transcripts.
   *  Resolves also when it has none (it never had a turn). */
  deleteSession(sessionId: string, cwd: string): Promise<void>;
  /** A stored conversation's messages in order; empty when there is none. */
  sessionMessages(sessionId: string, cwd: string): Promise<SdkStoredMessage[]>;
  /** Copy a stored conversation up to and including message `upTo` into a
   *  new one, leaving it as it was; the copy's id. */
  forkSession(sessionId: string, cwd: string, upTo: string): Promise<string>;
}

// --- Model-list aggregation (CDX-022) ---

/** The slice of a session handle the model-list aggregation needs. */
export interface ModelsQueryHandle {
  readonly isEnded: boolean;
  /** Ask this handle's query for the supported-model list. May reject (dead
   *  subprocess: "No conversation found with session ID …") or never settle
   *  (subprocess wedged pre-init — `supportedModels()` awaits the SDK's
   *  unbounded `initialization` promise). */
  queryModels(): Promise<SdkModelDescriptor[]>;
}

/** Per-handle budget for a supportedModels control request. A live CLI answers
 *  in ~1s (measured); anything slower is treated as dead and skipped. */
export const SUPPORTED_MODELS_TIMEOUT_MS = 3_000;

/** Budget for a discovery session: a cold spawn of the CLI (first run after
 *  an install, a slow disk) takes far longer than a live one answering. */
export const DISCOVERY_TIMEOUT_MS = 30_000;

/** How long a discovery session's answer stands in for a new one. The list
 *  only changes with a CLI upgrade or a login, and every phone asking would
 *  otherwise spawn a CLI of its own. */
export const DISCOVERY_CACHE_MS = 10 * 60_000;

/**
 * Bypass `query.supportedModels()` and ask a gateway directly for its model
 * list. Gated by `ENABLE_GATEWAY_MODEL_DISCOVERY` (operator opt-in, same as
 * `ANTHROPIC_BASE_URL` — see that constant's doc comment for the confirmed
 * root cause this works around).
 *
 * Auth: `CLAUDE_CODE_OAUTH_TOKEN` (subscription token, `claude setup-token`)
 * else `ANTHROPIC_API_KEY` — the SAME two the CLI subprocess itself would use
 * to talk to `ANTHROPIC_BASE_URL` (see env.ts's `buildClaudeEnv`
 * priority). Deliberately NOT the per-machine `anthropicApiKey` a paired
 * phone can set via `Intent`/`SetCredentials` — a gateway is bridge-operator
 * infrastructure (one `ANTHROPIC_BASE_URL` for the whole bridge process,
 * config'd like any other env var), not a per-phone credential; conflating
 * the two would mean "whichever machine happened to set credentials most
 * recently" silently deciding which token authenticates a gateway call that
 * has nothing to do with that machine.
 *
 * A router's model id is commonly `<provider>/<model>` (seen verbatim from a
 * real claude-code-router instance: `"Claude Code API/claude-sonnet-5"`,
 * `"Z.ai (Global) - Coding Plan/glm-5.2"`) — the prefix is the router's OWN
 * channel-selection key, required verbatim as `Options.model` on a later
 * request so the router knows which upstream to use. Only `label` is
 * cosmetic.
 *
 * The request carries a Claude Code User-Agent: claude-code-router answers
 * such a client in Anthropic's own `/v1/models` shape, which says how large
 * each model's context window is (when the router knows), and anyone else
 * with a plain list that does not. What it says about the 1M window is kept
 * for `modelSupports1mContext`; see `toGatewayModels`.
 */
export async function fetchGatewayModels(): Promise<SdkModelDescriptor[]> {
  const baseUrl = process.env.ANTHROPIC_BASE_URL;
  const token = process.env.CLAUDE_CODE_OAUTH_TOKEN || process.env.ANTHROPIC_API_KEY;
  if (!baseUrl || !token) {
    console.error('[SdkFacade] fetchGatewayModels: ANTHROPIC_BASE_URL or an auth token is not set');
    return [];
  }
  const models = await fetchProviderModels(baseUrl, {
    token,
    headers: { 'anthropic-version': '2023-06-01', 'user-agent': GATEWAY_USER_AGENT },
    decodeId: decodeRouterId,
    httpGet: gatewayGet,
    log: (line) => console.error(line),
    tag: '[SdkFacade] fetchGatewayModels:',
  });
  if (!models) return [];
  const parsed = toGatewayModels(models);
  for (const [id, oneMillion] of parsed.oneMillion) gatewayOneMillion.set(contextKey(id), oneMillion);
  return parsed.models;
}

/** Any `claude-code/…` agent gets claude-code-router's Anthropic-shaped
 *  model list, the one that carries context-window sizes. */
const GATEWAY_USER_AGENT = 'claude-code/1.0 (codedeck)';

/** claude-code-router's id for a model as it lists it to Claude Code:
 *  `anthropic/claude-ccr-h<hex>`, the hex being the router's own
 *  `<provider>/<model>` id in UTF-8. */
const CCR_ENCODED_ID = /^(?:anthropic\/)?claude-ccr-h((?:[0-9a-f]{2})+)$/i;

/** The router's own id for a model it listed to a Claude Code client (see
 *  `CCR_ENCODED_ID`); any other id unchanged. Only a request with
 *  `GATEWAY_USER_AGENT` is answered with encoded ids. */
export function decodeRouterId(listed: string): string {
  const hex = CCR_ENCODED_ID.exec(listed)?.[1];
  return (hex && Buffer.from(hex, 'hex').toString('utf8')) || listed;
}

/** The gateway's list, read with a shorter timeout than the host's other
 *  calls: a phone is waiting on it. Generous next to
 *  SUPPORTED_MODELS_TIMEOUT_MS all the same — a cold gateway enumerating
 *  several upstream providers is slower than one live CLI answering a
 *  control request. */
const gatewayGet: HttpGet = async (url, headers) => {
  const res = await fetch(url, { method: 'GET', headers, signal: AbortSignal.timeout(5_000) });
  return { status: res.status, text: await res.text() };
};

/** A model id compared without its `[1m]` marker or case. */
const contextKey = (id: string): string => id.replace(/\[1m\]$/i, '').toLowerCase();

/** Whether each gateway model has the 1M context window, as the gateway
 *  itself last said (by `contextKey`). Filled by `fetchGatewayModels`. */
const gatewayOneMillion = new Map<string, boolean>();

/** A window at least this large is the 1M tier (a provider's "1M" is not
 *  always exactly a million: 1 048 576, 1 050 000 and 1 310 720 all occur). */
const ONE_MILLION_CONTEXT = 1_000_000;

/**
 * A gateway's models (`sdk/providerModels`) as the phone's model list, plus
 * what each says about the 1M window: its own word when it gives one (a flag,
 * or a `[1m]` id), else its input-token limit; nothing for a plain list.
 *
 * claude-code-router answers a Claude Code client with an Anthropic-shaped
 * list whose ids it encodes and whose 1M models it marks; the shared parser
 * reads the marks, and `fetchGatewayModels` has it decode the ids
 * (`decodeRouterId`), so the id here is always the router's own — what a
 * session sends, and what the phone keeps as a machine's default. A model without a
 * name of its own is labelled by the part after its provider, which the
 * phone shows on its own.
 */
export function toGatewayModels(models: EndpointModel[]): { models: SdkModelDescriptor[]; oneMillion: Map<string, boolean> } {
  const oneMillion = new Map<string, boolean>();
  const list = models.map((m) => {
    const said =
      m.oneMillionContext ?? (m.contextWindow !== undefined ? m.contextWindow >= ONE_MILLION_CONTEXT : undefined);
    if (said !== undefined) oneMillion.set(m.id, said);
    return {
      id: m.id,
      label: m.label ?? (m.provider ? m.id.slice(m.provider.length + 1) : m.id),
      ...(m.provider ? { provider: m.provider } : {}),
    };
  });
  return { models: list, oneMillion };
}

/**
 * Ask every live handle for its model list and return the FIRST non-empty
 * answer (CDX-022). The old behavior — return whatever the first handle in
 * insertion order said — meant one dead handle (a failed resume-on-boot query
 * is always first after a bridge restart) poisoned the list forever: its
 * control request either rejects (→ `[]`) or never settles (→ the
 * models-request handler suspends and publishes nothing, with no error
 * logged — exactly the device symptom of CDX-022). Now a dead, hung, or
 * empty-answering handle just means "try the next one".
 */
export async function firstSupportedModels(
  handles: Iterable<ModelsQueryHandle>,
  timeoutMs: number = SUPPORTED_MODELS_TIMEOUT_MS,
  log?: (msg: string) => void,
): Promise<SdkModelDescriptor[]> {
  for (const handle of handles) {
    if (handle.isEnded) continue;
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const models = await Promise.race([
        handle.queryModels(),
        new Promise<never>((_, reject) => {
          timer = setTimeout(
            () => reject(new Error(`supportedModels timed out after ${timeoutMs}ms`)),
            timeoutMs,
          );
          timer.unref?.();
        }),
      ]);
      if (models.length > 0) return models;
    } catch (err) {
      log?.(`[SdkFacade] supportedModels: skipping dead handle: ${err}`);
    } finally {
      clearTimeout(timer);
    }
  }
  return [];
}

// --- Async input channel (ported verbatim from old sdkSession.ts) ---

/** Creates a controllable async generator that yields SDKUserMessage objects.
 *  Call push() to queue a message, and the generator will yield it. */
function createInputChannel(): {
  generator: AsyncGenerator<SDKUserMessage, void>;
  push: (msg: SDKUserMessage) => void;
  close: () => void;
} {
  const queue: SDKUserMessage[] = [];
  let resolve: (() => void) | null = null;
  let closed = false;

  const generator = (async function* () {
    while (!closed) {
      if (queue.length > 0) {
        yield queue.shift()!;
      } else {
        await new Promise<void>((r) => { resolve = r; });
        resolve = null;
      }
    }
  })();

  return {
    generator,
    push(msg: SDKUserMessage) {
      queue.push(msg);
      resolve?.();
    },
    close() {
      closed = true;
      resolve?.();
    },
  };
}

/**
 * Map a phone effort level to the SDK's Options.effort value (used at query()
 * construction). 'auto' / undefined → omit (model default).
 */
function toOptionsEffort(effort?: EffortLevel): 'low' | 'medium' | 'high' | 'xhigh' | 'max' | undefined {
  switch (effort) {
    case 'low':
    case 'medium':
    case 'high':
    case 'xhigh':
    case 'max':
      return effort;
    default:
      return undefined; // 'auto' or unset → model default
  }
}

/**
 * Locate the `claude` executable for Options.pathToClaudeCodeExecutable.
 * Order: explicit config path → CODEDECK_CLAUDE_PATH env → PATH → common
 * install locations (the native installer's `~/.local/bin` covers Windows
 * too, as `claude.exe`). Returns null when nothing is found (the SDK then
 * falls back to the binary its platform package ships).
 */
export function resolveClaudeExecutable(explicitPath?: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (explicitPath && isFile(explicitPath)) return explicitPath;

  const fromEnv = env.CODEDECK_CLAUDE_PATH?.trim();
  if (fromEnv && isFile(fromEnv)) return fromEnv;

  const home = os.homedir();
  return (
    findOnPath('claude', env) ??
    findInDirs(
      [
        path.join(home, '.claude', 'local'),
        path.join(home, '.local', 'bin'),
        path.join(home, 'bin'),
        '/usr/local/bin',
        '/usr/bin',
        '/opt/homebrew/bin',
      ],
      'claude',
    )
  );
}

/**
 * The Claude CLI's own cwd→directory-name mapping for `<config>/projects/`,
 * read out of the 2.1.220 binary:
 *
 *   function x0(e){let t=e.replace(/[^a-zA-Z0-9]/g,"-");
 *                  if(t.length<=axt)return t;return `${t.slice(0,axt)}-${eCh(e)}`}   // axt=200
 *
 * Under the cap the name is reproducible exactly. Over it the CLI appends a
 * Bun-hash suffix we cannot compute here, so we return every directory that
 * carries the truncated prefix and let the caller check them all — an over-long
 * cwd must degrade to "maybe", never to a confident "no".
 */
const CLAUDE_PROJECT_SLUG_MAX = 200;

export function claudeProjectDirs(
  cwd: string,
  env: Record<string, string | undefined> = process.env,
): string[] {
  const configDir = env.CLAUDE_CONFIG_DIR?.trim() || path.join(os.homedir(), '.claude');
  const root = path.join(configDir, 'projects');
  const slug = cwd.replace(/[^a-zA-Z0-9]/g, '-');
  if (slug.length <= CLAUDE_PROJECT_SLUG_MAX) return [path.join(root, slug)];
  const prefix = `${slug.slice(0, CLAUDE_PROJECT_SLUG_MAX)}-`;
  try {
    return fs.readdirSync(root)
      .filter((name) => name.startsWith(prefix))
      .map((name) => path.join(root, name));
  } catch {
    return [];
  }
}

/**
 * CDX-076: does the CLI already hold a conversation under this id, in this cwd?
 *
 * Proven on the real 2.1.220 binary (run-sheet check 43): `<uuid>.jsonl` is
 * written at the FIRST TURN, not at spawn — a session that was created and
 * never given a turn leaves no file (the project directory is not even
 * created) — and a spawn carrying `--session-id X` when `<X>.jsonl` DOES exist
 * dies immediately with `Error: Session ID X is already in use.` and exit 1.
 * The check is per-cwd: the same id spawns happily in a different project dir.
 *
 * Unknowable ⇒ taken. A wrongly-omitted `--session-id` costs nothing but a
 * CLI-minted conversation name; a wrongly-sent one is a fatal spawn failure.
 */
export function sdkConversationExists(
  sessionId: string,
  cwd: string,
  env: Record<string, string | undefined> = process.env,
): boolean {
  const dirs = claudeProjectDirs(cwd, env);
  for (const dir of dirs) {
    try {
      if (fs.existsSync(path.join(dir, `${sessionId}.jsonl`))) return true;
    } catch {
      return true; // cannot tell — assume taken (see above)
    }
  }
  return false;
}

/**
 * A revert's cut, remembered beside the conversation.
 *
 * A `resumeSessionAt` resume drops the turns after the message it names for
 * THIS process, but the CLI only writes the new branch into the transcript
 * when the next turn appends a message. A bridge restarted between a revert
 * and the next prompt would therefore resume the old chain, reverted turns
 * included. So the cut point is kept in a small sibling of `<id>.jsonl`,
 * read when the conversation is resumed, and removed once the first turn
 * after it has written the branch (its `init` proves the transcript now
 * carries it). The file holds one message uuid, never anything secret.
 */
const REVERT_MARKER = '.codedeck-revert';

/** The sibling of a conversation's `<id>.jsonl` called `suffix`: in the
 *  project directory that holds the transcript, else the first candidate. */
function conversationSibling(
  sessionId: string,
  cwd: string,
  suffix: string,
  env: Record<string, string | undefined> = process.env,
): string | null {
  const dirs = claudeProjectDirs(cwd, env);
  const holding = dirs.find((dir) => fs.existsSync(path.join(dir, `${sessionId}.jsonl`)));
  const dir = holding ?? dirs[0];
  return dir ? path.join(dir, `${sessionId}${suffix}`) : null;
}

/** A cut a revert left for the next resume: stop at message `at` while the
 *  conversation still ends at `last` (the message it ended on when the
 *  revert ran). Once a later turn is written the transcript ends elsewhere
 *  and the cut is in it, so the marker no longer applies. */
export interface RevertCut {
  at: string;
  last: string;
}

/** The cut a revert left beside this conversation, if any. */
export function revertCut(
  sessionId: string,
  cwd: string,
  env: Record<string, string | undefined> = process.env,
): RevertCut | undefined {
  const file = conversationSibling(sessionId, cwd, REVERT_MARKER, env);
  if (!file) return undefined;
  try {
    const parsed = JSON.parse(fs.readFileSync(file, 'utf8')) as { at?: unknown; last?: unknown };
    return typeof parsed.at === 'string' && parsed.at !== '' && typeof parsed.last === 'string'
      ? { at: parsed.at, last: parsed.last }
      : undefined;
  } catch {
    return undefined;
  }
}

/** Remember that a resume of `sessionId` must stop at message `at` until
 *  the transcript has absorbed the cut. False when it could not be
 *  written (the revert still holds in this process, but not across a
 *  restart — the caller logs it). */
export function rememberRevertCut(
  sessionId: string,
  cwd: string,
  cut: RevertCut,
  env: Record<string, string | undefined> = process.env,
): boolean {
  const file = conversationSibling(sessionId, cwd, REVERT_MARKER, env);
  if (!file) return false;
  try {
    fs.writeFileSync(file, JSON.stringify(cut));
    return true;
  } catch {
    return false;
  }
}

/** Remove the marker: the cut is in the transcript now, or the conversation
 *  is gone. Failure is harmless — a marker whose `last` no longer matches
 *  the transcript's end is ignored. */
export function forgetRevertCut(
  sessionId: string,
  cwd: string,
  env: Record<string, string | undefined> = process.env,
): void {
  const file = conversationSibling(sessionId, cwd, REVERT_MARKER, env);
  if (!file) return;
  try {
    fs.rmSync(file, { force: true });
  } catch {
    // See above.
  }
}

/**
 * Gateway model discovery mode — operator opt-in, off by default (the phone
 * still gets a model list either way; this only changes WHERE it comes from).
 *
 * `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1` is the SDK/CLI's OWN flag for
 * telling the Claude Code CLI subprocess to discover models from a gateway's
 * `/v1/models` and cache them to `~/.claude/cache/gateway-models.json`. Its
 * name suggests `firstSupportedModels()` (which drives `query.supportedModels()`
 * on a live session) would then just work — it does not, on a cold bridge
 * start, because of a confirmed upstream bug (reproduced against SDK 0.3.169
 * and 0.3.191; documented by the VS Code Copilot Chat team after they hit the
 * exact same thing routing Claude through their own proxy and gave up on this
 * flag entirely — see "Phase 18" of
 * https://github.com/microsoft/vscode/blob/main/src/vs/platform/agentHost/node/claude/roadmap.md):
 * the CLI's `initialize()` does NOT await the gateway fetch (fire-and-forget —
 * a deliberately delayed fake gateway showed `initialize()` resolving ~1.5s
 * before the response arrives), and `supportedModels()` is a ONE-SHOT snapshot
 * captured at `initialize()` time with no refresh push once discovery lands
 * later. Net effect: the FIRST query after every bridge restart sees only the
 * CLI's hardcoded built-in aliases (`default`/`sonnet`/`haiku`/…), and the
 * gateway's real model list only appears starting from the SECOND session —
 * exactly the "model list looks wrong right after a restart" shape.
 *
 * `fetchGatewayModels()` below sidesteps the bug the same way VS Code's own
 * proxy does: never route model discovery through `query.supportedModels()`'s
 * cache at all when this flag is set — call the gateway's `/v1/models`
 * directly, synchronously, every time the phone asks. Still gated behind this
 * SAME env var (rather than always-on whenever `ANTHROPIC_BASE_URL` is set)
 * because a plain, non-gateway `ANTHROPIC_BASE_URL` override (a private relay
 * to the real Anthropic API, say) has no reason to expose a router-flavored
 * `/v1/models` shape (see `fetchGatewayModels`'s doc comment on `<provider>/
 * <model>` ids) — this is specifically for routers, opted into explicitly.
 */
export const ENABLE_GATEWAY_MODEL_DISCOVERY = process.env.CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY === '1';

/**
 * 1M-token context window — always requested for a model that supports it,
 * no toggle. This is not gateway-specific: VS Code's own Copilot Chat hit
 * the identical gap calling Anthropic directly
 * (github.com/microsoft/vscode/issues/298901, "capped at 200K tokens even
 * when talking to the Anthropic API directly"). That issue proposed a
 * user-facing opt-in setting instead of always-on — deliberately not what
 * this does: CodeDeck has no per-session token-cost negotiation UI for the
 * maintainer to gate behind, and the 1M window is what "use the full model"
 * means from the phone's point of view.
 *
 * Two mechanisms exist, and only one works once `ANTHROPIC_BASE_URL` points
 * at a gateway/router (this bridge's normal deployment shape):
 * `Options.betas: ['context-1m-2025-08-07']` (sdk.d.ts's `SdkBeta`) and a
 * `[1m]` suffix on `Options.model` (e.g. `claude-sonnet-5[1m]`) — documented
 * at code.claude.com/docs/en/model-config: "Claude Code strips the suffix
 * before sending the model ID to your provider" (so it never reaches the
 * gateway literally) and "When `ANTHROPIC_BASE_URL` points at a gateway,
 * Claude Code can't verify 1M support. To use the full window, select
 * Sonnet 5 (1M context) in the model picker, which maps to `sonnet[1m]`."
 * Verified directly against this project's own test gateway with the real
 * SDK: `betas` alone left `modelUsage[model].contextWindow` at 200000 for a
 * native-1M model (Sonnet 5) exactly as the bug reports; adding the `[1m]`
 * suffix to `Options.model` reported the full 1000000 and completed
 * normally, for both a native-1M model and a legacy one. Both mechanisms are
 * set below — the suffix is the one that actually works behind a gateway,
 * `betas` is kept for the direct-to-Anthropic-API case and as a no-op
 * safety net elsewhere.
 *
 * Gated by model id (`modelSupports1mContext`) — sending an unsupported
 * model a beta header/suffix it doesn't recognize is harmless per
 * Anthropic's usual unknown-beta handling, but naming the actual boundary
 * here means a future model family that genuinely can't take it fails loudly
 * in review, not silently in the field.
 */

/** Whether to ask for the 1M context window for `model`.
 *
 *  Behind a gateway, what the gateway's own model list said decides
 *  (`fetchGatewayModels`, with gateway model discovery on): claude-code-router
 *  knows each upstream model's window and says so to a Claude Code client.
 *  That list is the only trustworthy source for a third-party model: Claude
 *  Code believes the `[1m]` marker on any non-`claude-*` id — verified live
 *  that `modelUsage[model].contextWindow` reads back 1000000 for
 *  `glm-4.7-flash[1m]`, a model with no 1M tier — so a live readback proves
 *  nothing.
 *
 *  A model the gateway has not described (discovery off, the list not
 *  fetched yet, or a size the router does not know) falls back to the
 *  families Anthropic documents the window for: Sonnet and Opus (sdk.d.ts
 *  says "Sonnet 4/4.5 only" for the beta; Anthropic's docs also list Opus,
 *  and Sonnet 5 is 1M-native), matched by family name since a router's id is
 *  often `<provider>/<model>`. Haiku is excluded: nothing documents a Haiku
 *  tier for it. */
export function modelSupports1mContext(model: string | undefined): boolean {
  if (!model) return false;
  const reported = gatewayOneMillion.get(contextKey(model));
  if (reported !== undefined) return reported;
  const m = model.toLowerCase();
  return m.includes('sonnet') || m.includes('opus');
}

/** Append the CLI's `[1m]` model-id marker (case-insensitive, never doubled
 *  — see `modelSupports1mContext`'s doc comment for why this is the
 *  mechanism that actually works behind a gateway). */
function with1mSuffix(model: string): string {
  return /\[1m\]$/i.test(model) ? model : `${model}[1m]`;
}

/** `model` as Claude Code is asked for it: marked for the 1M window when
 *  it has one. */
export function modelToSend(model: string): string {
  return modelSupports1mContext(model) ? with1mSuffix(model) : model;
}

/**
 * Build the SDK `Options` for one session spawn — extracted pure from the
 * RealSdkSessionHandle constructor so the mapping (notably the CDX-062
 * `fallbackModel` tri-state) is unit-testable without spawning anything.
 *
 * `conversationExists` is injected so the CDX-076 branch is testable without
 * a real `~/.claude/projects` tree.
 */
export function buildQueryOptions(
  opts: SdkSessionOptions,
  abortController: AbortController = new AbortController(),
  conversationExists: (
    sessionId: string,
    cwd: string,
    env?: Record<string, string | undefined>,
  ) => boolean = sdkConversationExists,
): Options {
  const optionsEffort = toOptionsEffort(opts.effortLevel);
  // CDX-062: undefined and null both omit Options.fallbackModel (no automatic
  // silent degrade — see DEFAULT_MODEL's doc comment); a caller can
  // still opt in with an explicit string.
  const fallbackModel = opts.fallbackModel ?? null;
  // CDX-076: the SDK maps `sessionId` → `--session-id=` and `resume` →
  // `--resume=` independently, so the mutual exclusion below is OURS. That is
  // fine — but `--session-id X` is a HARD spawn error once a conversation for
  // X exists in this cwd, and every "start fresh" recovery (CDX-056's turn-less
  // resume, CDX-073's post-drop restart) asks for exactly our own id again. The
  // recoveries are safe today because no file exists in those states — but only
  // by luck: a lost `sdkSessionId` registry write (CDX-075's whole-file update)
  // or a false-positive drop leaves the file behind and kills the spawn with an
  // error no restart can clear. So: claim the id only while it is free, and
  // otherwise send no id at all and let the CLI mint its own. Our `sessionId`
  // stays the CodeDeck-side identity the phone keys everything on; `init`'s
  // `session_id` remains the authoritative sdk id the runner persists and
  // resumes, exactly as it already does for a CLI-chosen id.
  const claimOwnId = !opts.resume && !conversationExists(opts.sessionId, opts.cwd, opts.env);
  // The model actually being requested for THIS session — an explicit pick,
  // or DEFAULT_MODEL when the phone left it unset AND this is a
  // plain Anthropic session (a provider-bound session with no explicit model
  // has no Anthropic model to assume at all — see isProviderBoundSession).
  // Deliberately independent of `fallbackModel` (Options.fallbackModel
  // controls whether the SDK may silently SUBSTITUTE a model on failure; this
  // only decides whether to ask for a bigger context window on the model
  // we're actually requesting) — a "Default model" session is exactly as
  // eligible for the beta as one that named Sonnet explicitly, regardless of
  // whether automatic fallback is enabled for that session.
  const requestedModel = opts.model
    ?? (isProviderBoundSession(opts) ? undefined : DEFAULT_MODEL);
  const wants1m = modelSupports1mContext(requestedModel);
  const betas = wants1m ? (['context-1m-2025-08-07'] as const) : undefined;
  // The model actually sent as Options.model: suffixed with `[1m]` when
  // eligible (the mechanism that works behind a gateway — see
  // modelSupports1mContext's doc comment), otherwise exactly `requestedModel`.
  // Forwarded whenever `requestedModel` is defined, not just when the caller
  // supplied `opts.model` — a "Default model" session is exactly as eligible
  // for the 1M window as one that named Sonnet explicitly.
  const sentModel = requestedModel === undefined ? undefined : modelToSend(requestedModel);
  return {
    ...(opts.resume
      ? { resume: opts.resume, ...(opts.resumeSessionAt ? { resumeSessionAt: opts.resumeSessionAt } : {}) }
      : claimOwnId ? { sessionId: opts.sessionId } : {}),
    cwd: opts.cwd,
    permissionMode: toClaudePermissionMode(opts.permissionMode),
    abortController,
    canUseTool: opts.canUseTool,
    // The file checkpoints a revert restores from. Every query turns it on,
    // resumes included: a conversation resumed without it could never take
    // a prompt back.
    enableFileCheckpointing: true,
    // `local` is the project's `settings.local.json`, which the driver also
    // counts as a hook source: leaving it out would run a phone session with
    // different settings from the user's own terminal in the same project.
    settingSources: ['user', 'project', 'local'],
    // A hook's answer arrives just before the ask it causes, so the driver
    // can tell a hook's ask from Claude Code's own.
    includeHookEvents: true,
    // Stream the assistant's reply as it is written (`stream_event` messages
    // carrying Anthropic text deltas), so the phone can show it live. The
    // complete message still follows as its own `assistant` message.
    includePartialMessages: true,
    systemPrompt: { type: 'preset', preset: 'claude_code' },
    tools: { type: 'preset', preset: 'claude_code' },
    ...(fallbackModel !== null ? { fallbackModel } : {}),
    ...(sentModel ? { model: sentModel } : {}),
    ...(optionsEffort ? { effort: optionsEffort } : {}),
    ...(opts.pathToClaudeCodeExecutable
      ? { pathToClaudeCodeExecutable: opts.pathToClaudeCodeExecutable }
      : {}),
    env: withSessionStateEvents(opts.env),
    ...(betas ? { betas: [...betas] } : {}),
  };
}

/**
 * The CLI only emits `system/session_state_changed` (running / idle — the
 * turn-boundary signal the driver derives the turn state from) when
 * CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS is set; without it a Claude Code
 * session never reads as running and the phone never shows the turn in
 * progress. Options.env REPLACES the child environment, so the flag goes on
 * top of the caller's env, or of the inherited one when there is none.
 */
export function withSessionStateEvents(env: Record<string, string> | undefined): Record<string, string> {
  const base: Record<string, string> = {};
  if (env) {
    Object.assign(base, env);
  } else {
    for (const [k, v] of Object.entries(process.env)) {
      if (v !== undefined) base[k] = v;
    }
  }
  base.CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS = '1';
  return base;
}

// --- Real implementation over query() ---

class RealSdkSessionHandle implements SdkSessionHandle {
  private readonly q: Query;
  private readonly input: ReturnType<typeof createInputChannel>;
  private readonly abortController: AbortController;
  private ended = false;

  /** CDX-062: bound to a custom provider — this handle must never answer the
   *  machine-wide (Anthropic) model list. CDX-071: decided from the session's
   *  own options, never from the inherited environment. */
  readonly customProvider: boolean;

  constructor(opts: SdkSessionOptions) {
    this.input = createInputChannel();
    this.abortController = new AbortController();
    this.customProvider = isProviderBoundSession(opts);

    this.q = query({
      prompt: this.input.generator,
      options: buildQueryOptions(opts, this.abortController),
    });
  }

  /** The underlying Query — used by RealSdkFacade for supportedModels(). */
  get rawQuery(): Query {
    return this.q;
  }

  get isEnded(): boolean {
    return this.ended;
  }

  /** ModelsQueryHandle: this handle's supported-model list, SDK shape → ours. */
  async queryModels(): Promise<SdkModelDescriptor[]> {
    const fn = (this.q as Partial<Pick<Query, 'supportedModels'>>).supportedModels;
    if (typeof fn !== 'function') return [];
    const models = await fn.call(this.q);
    return models.map((m) => ({
      id: m.value,
      label: m.displayName,
      ...(m.resolvedModel ? { resolvedModel: m.resolvedModel } : {}),
    }));
  }

  messages(): AsyncIterable<SDKMessage> {
    return this.q;
  }

  pushInput(text: string): void {
    this.input.push({
      type: 'user',
      message: { role: 'user', content: text },
      parent_tool_use_id: null,
    });
  }

  async setPermissionMode(mode: PermissionMode): Promise<void> {
    await this.q.setPermissionMode(toClaudePermissionMode(mode));
  }

  /** Sent like a spawn's model (`buildQueryOptions`): with the `[1m]`
   *  marker when the model has the 1M window, or a switch would leave the
   *  session on the 200k one. */
  async setModel(model: string): Promise<void> {
    await this.q.setModel(modelToSend(model));
  }

  async setEffort(level: EffortLevel): Promise<void> {
    // SDK 0.3.220+ applyFlagSettings accepts the full effort set INCLUDING a
    // session-scoped 'max' — the old mid-session max→xhigh downgrade is
    // obsolete (CDB-029) and deliberately not ported. 'auto' → null resets to
    // the model default.
    await this.q.applyFlagSettings({ effortLevel: toOptionsEffort(level) ?? null });
  }

  async interrupt(): Promise<void> {
    await this.q.interrupt();
  }

  async stopTask(taskId: string): Promise<void> {
    await this.q.stopTask(taskId);
  }

  async probeReady(): Promise<void> {
    // supportedModels() is a read-only control request the CLI answers as soon
    // as it is up — verified to resolve ~1s after spawn on an idle session and
    // to reject immediately when the executable is missing/broken.
    await this.q.supportedModels();
  }

  async getContextUsage(): Promise<SdkContextUsage | null> {
    // getContextUsage is typed on Query, but the underlying Claude Code binary
    // may not implement the control request — feature-detect + try/catch.
    const fn = (this.q as Partial<Pick<Query, 'getContextUsage'>>).getContextUsage;
    if (typeof fn !== 'function') return null;
    try {
      const res = await fn.call(this.q);
      return {
        ...(typeof res?.percentage === 'number' && isFinite(res.percentage)
          ? { percentage: res.percentage }
          : {}),
        ...(typeof res?.maxTokens === 'number' && res.maxTokens > 0
          ? { contextWindow: res.maxTokens }
          : {}),
        details: res,
      };
    } catch {
      return null;
    }
  }

  async supportedCommands(): Promise<SdkSlashCommand[] | null> {
    const fn = (this.q as Partial<Pick<Query, 'supportedCommands'>>).supportedCommands;
    if (typeof fn !== 'function') return null;
    try {
      const commands = await fn.call(this.q);
      return commands
        .filter((c) => typeof c?.name === 'string' && c.name !== '')
        .map((c) => ({ name: c.name, description: c.description, argumentHint: c.argumentHint }));
    } catch {
      return null;
    }
  }

  async reloadPlugins(): Promise<void> {
    const fn = (this.q as Partial<Pick<Query, 'reloadPlugins'>>).reloadPlugins;
    if (typeof fn !== 'function') return;
    try {
      await fn.call(this.q);
    } catch {
      // Best effort: the next session loads them anyway.
    }
  }

  async mcpServerStatus(): Promise<SdkMcpServerStatus[] | null> {
    const fn = (this.q as Partial<Pick<Query, 'mcpServerStatus'>>).mcpServerStatus;
    if (typeof fn !== 'function') return null;
    try {
      const servers = await fn.call(this.q);
      return servers
        .filter((s) => typeof s?.name === 'string')
        .map((s) => ({
          name: s.name,
          status: s.status,
          ...(s.error ? { error: s.error } : {}),
          ...(Array.isArray(s.tools) ? { tools: s.tools.length } : {}),
        }));
    } catch {
      return null;
    }
  }

  async toggleMcpServer(name: string, enabled: boolean): Promise<void> {
    const fn = (this.q as Partial<Pick<Query, 'toggleMcpServer'>>).toggleMcpServer;
    if (typeof fn !== 'function') throw new Error('This Claude Code cannot switch MCP servers in a session.');
    await fn.call(this.q, name, enabled);
  }

  async rewindFiles(userMessageId: string, options?: { dryRun?: boolean }): Promise<SdkRewindResult> {
    const fn = (this.q as Partial<Pick<Query, 'rewindFiles'>>).rewindFiles;
    if (typeof fn !== 'function') throw new Error('This Claude Code cannot restore files to an earlier prompt.');
    return fn.call(this.q, userMessageId, options);
  }

  async getUsageSnapshot(): Promise<unknown | null> {
    // The method name is intentionally unstable; reach it dynamically + feature-detect.
    const q = this.q as unknown as {
      usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET?: () => Promise<unknown>;
    };
    const fn = q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET;
    if (typeof fn !== 'function') return null;
    try {
      return await fn.call(this.q);
    } catch {
      return null;
    }
  }

  async end(): Promise<void> {
    if (this.ended) return;
    this.ended = true;
    this.input.close();
    this.abortController.abort();
  }
}

/**
 * Ask a throwaway session for the model list. The CLI answers the
 * supportedModels control request right after it spawns, with no user
 * message sent — so the session never runs a turn, writes no conversation
 * file, and costs no tokens. It runs in the temp directory so no project's
 * settings shape the answer, and is ended as soon as it has answered (or
 * failed to).
 */
async function discoverModels(discovery: ModelDiscoveryOptions): Promise<SdkModelDescriptor[]> {
  const handle = new RealSdkSessionHandle({
    sessionId: randomUUID(),
    cwd: os.tmpdir(),
    permissionMode: 'plan',
    canUseTool: async () => ({ behavior: 'deny', message: 'This session only lists models.' }),
    ...(discovery.pathToClaudeCodeExecutable ? { pathToClaudeCodeExecutable: discovery.pathToClaudeCodeExecutable } : {}),
  });
  // Nothing else reads this query's stream; drained so it never backs up,
  // and so the abort at the end does not surface as an unhandled rejection.
  void (async () => {
    for await (const _ of handle.messages()) {
      // discarded
    }
  })().catch(() => {});
  try {
    return await firstSupportedModels([handle], DISCOVERY_TIMEOUT_MS, (m) => console.error(m));
  } finally {
    await handle.end();
  }
}

export class RealSdkFacade implements SdkFacade {
  private handles = new Set<RealSdkSessionHandle>();
  /** The discovery session in flight — concurrent askers share it. */
  private discovering: Promise<SdkModelDescriptor[]> | null = null;
  private discovered: { models: SdkModelDescriptor[]; at: number } | null = null;

  constructor() {
    // A session's context window is decided when it spawns, from what the
    // gateway said about its model: ask once up front, so a session resumed
    // right after a restart, before any phone asked for the list, does not
    // fall back to the family rule.
    if (ENABLE_GATEWAY_MODEL_DISCOVERY) void fetchGatewayModels();
  }

  createSession(opts: SdkSessionOptions): SdkSessionHandle {
    const handle = new RealSdkSessionHandle(opts);
    this.handles.add(handle);
    return handle;
  }

  async supportedModels(discovery?: ModelDiscoveryOptions): Promise<SdkModelDescriptor[]> {
    // See ENABLE_GATEWAY_MODEL_DISCOVERY's doc comment for why this bypasses
    // query.supportedModels() entirely rather than trying to use it — a
    // discovery session would answer with the same stale built-in aliases.
    if (ENABLE_GATEWAY_MODEL_DISCOVERY) {
      return fetchGatewayModels();
    }
    const live = await this.liveSupportedModels();
    if (live.length > 0 || !discovery) return live;
    if (this.discovered && Date.now() - this.discovered.at < DISCOVERY_CACHE_MS) return this.discovered.models;
    if (!this.discovering) {
      const attempt = discoverModels(discovery).then((models) => {
        if (models.length > 0) this.discovered = { models, at: Date.now() };
        return models;
      });
      this.discovering = attempt;
      void attempt.finally(() => {
        if (this.discovering === attempt) this.discovering = null;
      }).catch(() => {});
    }
    return this.discovering;
  }

  private async liveSupportedModels(): Promise<SdkModelDescriptor[]> {
    // supportedModels() is a control request on a live Query — try EVERY live
    // session's query, first non-empty answer wins (CDX-022: a dead handle
    // must not poison the list).
    for (const handle of [...this.handles]) {
      if (handle.isEnded) this.handles.delete(handle);
    }
    // CDX-062: a handle bound to a custom provider would answer with THAT
    // provider's models — a lone live Kimi session must not poison the
    // machine-wide Anthropic model list. Skip such handles. (CDX-071: the
    // binding is read from session options, not from ANTHROPIC_BASE_URL in the
    // operator's own env, which flagged every Anthropic session on a machine
    // configured for an LLM gateway.)
    return firstSupportedModels([...this.handles].filter((h) => !h.customProvider));
  }

  // The CLI names a conversation's project folder after the directory
  // exactly as it was spawned in, while the SDK's `dir` lookups resolve the
  // path first: a directory with another spelling (a Windows 8.3 short name,
  // `C:\Users\RUNNER~1`) is then looked for in a folder that does not
  // exist. Without `dir` the SDK searches every project, which finds it —
  // a conversation id is a UUID, so the search cannot find another one.

  async sessionMessages(sessionId: string, cwd: string): Promise<SdkStoredMessage[]> {
    const found = await getSessionMessages(sessionId, { dir: cwd });
    return found.length > 0 ? found : getSessionMessages(sessionId);
  }

  async forkSession(sessionId: string, cwd: string, upTo: string): Promise<string> {
    try {
      return (await forkSession(sessionId, { dir: cwd, upToMessageId: upTo })).sessionId;
    } catch {
      return (await forkSession(sessionId, { upToMessageId: upTo })).sessionId;
    }
  }

  async deleteSession(sessionId: string, cwd: string): Promise<void> {
    try {
      await deleteSession(sessionId, { dir: cwd });
    } catch (err) {
      // The SDK also throws when it finds no transcript, which a conversation
      // that never had a turn does not have: only a transcript still there
      // is a failure.
      const left = claudeProjectDirs(cwd).some((dir) => fs.existsSync(path.join(dir, `${sessionId}.jsonl`)));
      if (!left) return;
      await deleteSession(sessionId).catch(() => {
        throw err;
      });
    }
  }
}
