/**
 * The Claude Code driver, over the Claude Agent SDK (through the facade in
 * facade.ts, the one module that touches the SDK itself).
 *
 * A `ClaudeSession` turns one SDK query into session events: the SDK's
 * `init` becomes `info` (conversation id, resolved model, actual mode) and
 * confirms the session, `session_state_changed` becomes the turn state,
 * each main-agent step and `result` refresh the context numbers, and every message is
 * translated into entries by adapter.ts. Its `canUseTool` callback is where
 * Claude Code's modes get their meaning — which calls run unasked, which
 * need the user, and how plan approval switches the mode.
 */
import { randomUUID } from 'node:crypto';
import * as os from 'node:os';
import * as path from 'node:path';
import type { Driver, DriverSession, McpManager, PluginManager, SessionContext, SessionMcpState } from '../../sdk/driver';
import { mcpStatus } from '../../sdk/mcp';
import type { HttpPost } from '../../sdk/net';
import type { ProviderHttp } from '../../sdk/net';
import { ANTHROPIC_API, checkToken, listModels } from '../../sdk/providerApi';
import type { EndpointModel } from '../../sdk/providerModels';
import { isBenignPlanDirWrite } from './policy';
import { PERMISSION_ALLOW, PERMISSION_ALLOW_ALWAYS, PERMISSION_DENY, toolLocations, unknownToolReporter } from '../../sdk/tools';
import { claudeTool } from './tools';
import { newTranslateContext, type TranslateContext } from '../../sdk/transcript';
import { PartialCoalescer } from '../../sdk/partial';
import { ClaudePartTracker } from './partials';
import { slashCommand } from '../../sdk/commands';
import type {
  AgentInfo,
  ModelEntry,
  OptionChoice,
  OutputEntry,
  ProviderBinding,
  RevertPoint,
  SessionOption,
  SlashCommand,
  StartSession,
  UsageData,
} from '../../sdk/types';
import { sdkMessageToEntries } from './adapter';
import { redactSecrets } from '../../sdk/redact';
import { ANTHROPIC_API_KEY_CREDENTIAL, buildClaudeEnv } from './env';
import { CLAUDE_STYLE } from './style';
import {
  DEFAULT_MODEL,
  forgetRevertCut,
  modelSupports1mContext,
  rememberRevertCut,
  revertCut,
  type ModelDiscoveryOptions,
  type SdkAssistantMessage,
  type SdkAuthStatusMessage,
  type SdkCanUseTool,
  type SdkFacade,
  type SdkMessage,
  type SdkModelDescriptor,
  type SdkPartialAssistantMessage,
  type SdkPermissionResult,
  type SdkPermissionUpdate,
  type SdkSessionHandle,
  type SdkSessionOptions,
  type SdkStoredMessage,
  type SdkSystemMessage,
} from './facade';
import { findForkPrompt, forkPointMissing, revertPointMissing } from '../../sdk/fork';
import { ClaudeMcp } from './mcp';
import { ClaudePlugins, execCli, hookPluginOf, type CliRunner, type LoadedPlugin } from './plugins';
import { contextBreakdown } from './context';
import { normalizeUsage } from './usage';

export const CLAUDE_CODE_AGENT_ID = 'claude-code';

/** The mode in which every tool call runs without asking. */
export const AUTO_APPROVE_MODE = 'default';
const DEFAULT_MODE = 'plan';
/** Opus 5.5's own default, set explicitly so every session's effort is
 *  known rather than left to whatever the model or CLI picks. */
const DEFAULT_EFFORT = 'medium';
/** How long a fresh session's control-channel probe may take before the CLI
 *  is taken to be unresponsive: a session that never confirms would
 *  otherwise neither report `ready` nor end. Generous because the first
 *  start also pays for extracting the binary (and an antivirus scan of it on
 *  Windows); the same bound as the ACP `initialize` handshake. */
export const PROBE_TIMEOUT_MS = 120_000;

export const CLAUDE_MODES: OptionChoice[] = [
  { id: 'plan', label: 'Plan', description: 'Plan first; nothing runs until you approve the plan' },
  { id: AUTO_APPROVE_MODE, label: 'YOLO', description: 'Run every tool without asking' },
  { id: 'acceptEdits', label: 'Edits', description: 'Accept file edits; ask before other tools' },
];

export const CLAUDE_EFFORTS: OptionChoice[] = [
  { id: 'auto', label: 'Auto', description: "The model's own default" },
  { id: 'low', label: 'Low' },
  { id: 'medium', label: 'Medium' },
  { id: 'high', label: 'High' },
  { id: 'xhigh', label: 'XHigh' },
  { id: 'max', label: 'Max' },
];

/** Plan approval option ids are the mode the session continues in, except
 *  `revise`, which keeps it planning. */
export const PLAN_REVISE = 'revise';
export const PLAN_APPROVAL_OPTIONS: OptionChoice[] = [
  { id: 'acceptEdits', label: 'Approve, auto-accept edits' },
  { id: AUTO_APPROVE_MODE, label: 'Approve and run without asking' },
  { id: PLAN_REVISE, label: 'Keep planning', description: 'Stay in plan mode and send feedback' },
];

const isMode = (id: string): boolean => CLAUDE_MODES.some((m) => m.id === id);
const isEffort = (id: string): boolean => CLAUDE_EFFORTS.some((e) => e.id === id);

/** A context window no larger than this is the plain tier, not the 1M beta. */
const PLAIN_CONTEXT_WINDOW = 200_000;

/** Tool results are shown on the phone as the card's own outcome, so a
 *  denied call explains itself to the model instead. */
const USER_DENIED = 'User denied';
const KEEP_PLANNING = 'The user wants to keep planning — revise the plan with their feedback.';
const KEEP_PLANNING_WITH_FEEDBACK = 'The user wants to keep planning. Revise the plan with their feedback:';

/** A model id compared the way the CLI would: case aside, and without the
 *  `[1m]` context marker it strips before sending. */
const modelKey = (id: string): string => withoutContextMarker(id).toLowerCase();
const withoutContextMarker = (id: string): string => id.replace(/\[1m\]$/i, '');
/** A gateway's `<channel>/<model>` id without its channel. */
const lastSegment = (id: string): string => id.slice(id.lastIndexOf('/') + 1);

/**
 * Why Claude Code cannot run `model` — undefined when it can, or when that
 * cannot be told. A provider-bound session runs only its profile's models
 * (when the profile lists any). Otherwise the model must be one the CLI's
 * model list offers — by id, by the canonical id an alias row resolves to,
 * or, for a gateway's `<channel>/<model>` ids, by the model part — or a
 * plain `claude-*` id, which the Anthropic API and gateways both route even
 * when the list only names it by alias. With no list known yet, anything is
 * let through rather than guessed at.
 */
export function unsupportedModelReason(
  model: string,
  known: SdkModelDescriptor[],
  provider?: ProviderBinding | null,
): string | undefined {
  const key = modelKey(model);
  if (provider) {
    if (provider.models.length === 0 || provider.models.some((m) => modelKey(m.id) === key)) return undefined;
    return `The provider profile '${provider.id}' does not offer the model '${model}' — choose one of its models.`;
  }
  if (known.length === 0 || /^claude-[^/]*$/.test(key)) return undefined;
  const offered = known.some((m) => {
    const ids = [m.id, ...(m.resolvedModel ? [m.resolvedModel] : [])].map(modelKey);
    return ids.includes(key) || ids.some((id) => lastSegment(id) === lastSegment(key));
  });
  if (offered) return undefined;
  return `Claude Code does not offer the model '${model}' on this bridge — choose one from its model list.`;
}

/** What one session needs. */
export interface ClaudeDriverOptions {
  facade: SdkFacade;
  /** The `claude` executable, or its on-demand install still in progress
   *  (the session waits for it). Unset: the SDK's own resolution. */
  claudePath?: string | Promise<string>;
  /** Why the session cannot switch to a model, if it cannot. */
  checkModel?: (model: string) => string | undefined;
}

export interface ClaudeDriverDeps {
  facade: SdkFacade;
  /** An explicit `claude` executable. */
  claudePath?: string;
  /** Installs the binary when there is none (and no `claudePath`). */
  installClaude?: () => Promise<string>;
  /** Outbound HTTP for the API-key check. */
  httpPost?: HttpPost;
  /** Outbound HTTP to provider profiles' endpoints. */
  providerHttp?: ProviderHttp;
  /** Spawn a throwaway session for the model list when no live session can
   *  answer it — and once at start, so the list is ready before any session
   *  exists. */
  discoverModels?: boolean;
  /** Manage plugins through the CLI (the `claude` binary sessions run, or
   *  `runCli` in tests). */
  managePlugins?: boolean;
  /** Manage the user-scope MCP servers through the same CLI. */
  manageMcp?: boolean;
  runCli?: CliRunner;
  /** Read the release of the `claude` sessions run (the catalog's
   *  `version`). */
  readVersion?: () => Promise<string | undefined>;
}

/** The credential values one session's parameters carry. */
function sessionSecrets(params: StartSession): string[] {
  return [
    ...Object.values(params.credentials ?? {}),
    ...Object.values(params.env ?? {}),
    ...(params.provider ? [params.provider.authToken] : []),
  ];
}

export class ClaudeSession implements DriverSession {
  private handle: SdkSessionHandle | null = null;
  private readonly translate: TranslateContext;
  /** Told a tool name no agent's table lists, which the log then carries. */
  private readonly reportUnknownTool: (toolName: string) => void;
  /** The conversation the query continues; a fork's copy once it is made. */
  private resumeTarget: string | null;
  /** The conversation's id as the CLI has it: `params.resume`, a fork's
   *  copy, or the `init` the first turn reported. A revert reads the stored
   *  transcript by it. */
  private conversation: string | null;
  /** With `resumeTarget`: resume only up to this chain entry (a revert's
   *  cut at the message before the prompt). */
  private resumeAt: string | null = null;
  /** At the first prompt there is no message to resume at: a revert there
   *  starts a conversation of its own, with this new id (reported at once,
   *  so a bridge restart does not resume the old, reverted one). */
  private freshConversation: string | null = null;
  /** A revert is shutting the old query down to start the next one; its
   *  stream ending is the intent, not the session ending. */
  private replacing = false;
  /** This resume applied a revert's remembered cut; its first `init`
   *  proves the transcript has the branch, so the marker can go. */
  private cutPending = false;
  /** The `claude` executable this session spawned (resolved once). */
  private resolvedClaudePath: string | undefined;
  /** Every credential value this session was handed. The SDK's errors carry
   *  the CLI's stderr tail, which can quote the environment it ran in, so
   *  these are removed from anything the session logs or reports. */
  private readonly secrets: readonly string[];
  /** Coalesces the SDK's streamed deltas into `partial` events (sdk/partial):
   *  a few signed, relayed updates a second, not one per token. */
  private readonly partials: PartialCoalescer;
  /** Pairs each streamed text block with the `text` entry that completes it. */
  private readonly blocks = new ClaudePartTracker();
  private mode: string;
  private model: string | undefined;
  private effort: string | undefined;
  /** Input sent while the Claude Code binary is still being installed. */
  private queuedInput: string[] = [];
  private ready = false;
  private ended = false;
  /** The loop reading the SDK's messages; it finishes once the CLI has
   *  closed its stream, that is, has exited. */
  private consuming: Promise<void> | null = null;
  /** Load the plugins as they are on disk now. */
  async reloadPlugins(): Promise<void> {
    if (!this.ended) await this.handle?.reloadPlugins();
  }

  get isEnded(): boolean {
    return this.ended;
  }

  /** Messages seen on this spawn. >0 proves the subprocess came up and (if a
   *  resume was asked for) the conversation resolved — so a later exit is
   *  some OTHER failure, whatever its stderr tail says. */
  private messages = 0;
  private turn: 'idle' | 'running' = 'idle';
  /** The SDK has sent a `session_state_changed`. Until it does, the turn
   *  state is derived from input sent / `result` received instead; once it
   *  has, its events are the only source, since they also cover background
   *  work that outlives the `result`. */
  private sawStateEvents = false;
  private contextWindow: number | undefined;
  private contextPercentage: number | undefined;
  private contextRefresh: 'idle' | 'running' | 'again' = 'idle';
  private loggedContextMismatch = false;
  /** Most recent Task/Agent subagent_type — a best-effort label for a
   *  sub-agent's permission card (the SDK only exposes an opaque agent id). */
  private lastSubagentType: string | undefined;
  /** PreToolUse hooks that answered "ask", oldest first, until their ask
   *  arrives: `canUseTool` is not told a hook asked, only why. */
  private hookAsks: HookAsk[] = [];
  /** The plugins this session loaded, as `init` names them: a hook's ask
   *  names the plugin it comes from when exactly one declares it. */
  private plugins: LoadedPlugin[] = [];
  /** Commands whose UX is bound to Claude Code's own terminal (its status
   *  line, colours, …), as `init` names them — never offered on the phone. */
  private readonly terminalCommands = new Set<string>();

  constructor(
    private readonly params: StartSession,
    private readonly ctx: SessionContext,
    private readonly options: ClaudeDriverOptions,
  ) {
    this.resumeTarget = params.resume ?? null;
    this.conversation = params.resume ?? null;
    this.secrets = sessionSecrets(params);
    this.reportUnknownTool = unknownToolReporter((message) => this.ctx.log(message));
    this.translate = newTranslateContext(this.reportUnknownTool);
    this.partials = new PartialCoalescer((update) => {
      if (!this.ended) this.ctx.emit({ type: 'partial', ...update });
    });
    this.mode = params.mode ?? DEFAULT_MODE;
    // A provider-bound session has no Anthropic model to fall back on; the
    // bridge hands it the profile's own default.
    this.model = params.model ?? (params.provider ? undefined : DEFAULT_MODEL);
    this.effort = params.effort ?? DEFAULT_EFFORT;
  }

  /** Spawn the query. Throws synchronously for an unusable session (a
   *  provider binding that must not be used) — nothing has started then.
   *  While the Claude Code binary is still being installed, the spawn waits
   *  for it; a failed install ends the session with the reason. */
  start(): void {
    const env = buildClaudeEnv(this.params);
    const claudePath = this.options.claudePath;
    if (this.params.fork) {
      const fork = this.params.fork;
      void (async () => {
        this.resumeTarget = await this.copyConversation(fork);
        const resolved = await claudePath;
        if (!this.ended) this.spawn(env, resolved);
      })().catch((err: unknown) => this.finish(err instanceof Error ? err.message : String(err)));
      return;
    }
    if (this.params.resume && revertCut(this.params.resume, this.params.cwd)) {
      // A resume with a revert's cut to honour (see pendingRevertCut) waits
      // for one transcript read; every other resume spawns at once.
      const resume = this.params.resume;
      void (async () => {
        this.resumeAt = await this.pendingRevertCut(resume);
        this.cutPending = this.resumeAt !== null;
        const resolved = await claudePath;
        if (!this.ended) this.spawn(env, resolved);
      })().catch((err: unknown) => this.finish(err instanceof Error ? err.message : String(err)));
      return;
    }
    if (typeof claudePath === 'object') {
      claudePath.then(
        (resolved) => {
          if (!this.ended) this.spawn(env, resolved);
        },
        (err) => this.finish(err instanceof Error ? err.message : String(err)),
      );
    } else {
      this.spawn(env, claudePath);
    }
  }

  /**
   * Where a resume of `conversation` must stop, when a revert left a cut
   * the transcript has not absorbed yet: the CLI only writes a truncating
   * resume's branch on the next turn, so a bridge restarted before then
   * would otherwise load the reverted turns. The marker applies only while
   * the conversation still ends where the revert left it; once a later
   * turn is written it is stale and the transcript itself carries the cut.
   */
  private async pendingRevertCut(conversation: string): Promise<string | null> {
    const cut = revertCut(conversation, this.params.cwd);
    if (!cut) return null;
    try {
      const messages = await this.options.facade.sessionMessages(conversation, this.params.cwd);
      const last = messages[messages.length - 1]?.uuid;
      if (last === cut.last) return cut.at;
      // A later turn is in the transcript: its branch already carries the
      // cut, so the marker has done its job.
      forgetRevertCut(conversation, this.params.cwd);
      return null;
    } catch {
      // The transcript could not be read; resuming plainly is better than
      // guessing at a cut.
      return null;
    }
  }

  /**
   * The copy a fork runs on: the conversation up to the message before the
   * prompt (`forkSession` keeps the message it is given). The prompt is
   * found among the user's own messages — a user message that carries tool
   * results is the SDK's, not a prompt. At the first prompt there is nothing
   * to copy, so the session starts a conversation of its own (null).
   */
  private async copyConversation(fork: NonNullable<StartSession['fork']>): Promise<string | null> {
    const messages = await this.options.facade.sessionMessages(fork.from, this.params.cwd);
    const at = findForkPrompt(messages, promptText, fork);
    if (at < 0) throw new Error(forkPointMissing(fork));
    if (at === 0) return null;
    const copy = await this.options.facade.forkSession(fork.from, this.params.cwd, messages[at - 1]!.uuid);
    this.ctx.log(`[claude] forked ${fork.from} before its prompt into ${copy}`);
    return copy;
  }

  private spawn(env: ReturnType<typeof buildClaudeEnv>, claudePath: string | undefined, replacing = false): void {
    this.resolvedClaudePath = claudePath;
    const opts: SdkSessionOptions = {
      sessionId: this.freshConversation ?? this.params.sessionId,
      cwd: this.params.cwd,
      permissionMode: this.mode,
      canUseTool: this.canUseTool,
      ...(this.model ? { model: this.model } : {}),
      ...(this.effort ? { effortLevel: this.effort } : {}),
      // A provider-bound session must never fall back to an Anthropic model,
      // and never answers the machine-wide model list.
      ...(this.params.provider ? { providerId: this.params.provider.id, fallbackModel: null } : {}),
      ...(this.resumeTarget
        ? { resume: this.resumeTarget, ...(this.resumeAt ? { resumeSessionAt: this.resumeAt } : {}) }
        : {}),
      ...(claudePath ? { pathToClaudeCodeExecutable: claudePath } : {}),
      ...(env ? { env } : {}),
    };
    const handle = this.options.facade.createSession(opts);
    this.handle = handle;
    // Messages seen on this spawn, for the resume-lost discriminator.
    this.messages = 0;
    this.conversation = this.resumeTarget ?? this.freshConversation ?? this.conversation;
    for (const text of this.queuedInput.splice(0)) handle.pushInput(text);
    if (replacing) {
      // A revert keeps the session ready across its restart. A conversation
      // started fresh (a revert at the first prompt) has its id announced
      // now, before any turn, so a bridge restart resumes the new one rather
      // than the conversation the revert took back.
      if (this.freshConversation) this.ctx.emit({ type: 'info', nativeSessionId: this.freshConversation });
    } else if (this.resumeTarget) {
      // A resumed query accepts input right away; its init follows the
      // first turn.
      this.markReady();
    } else {
      // The SDK emits `init` only after the first user message, so a fresh
      // idle session is confirmed by a control-channel round trip instead.
      this.probe(handle);
    }
    // A cut this spawn applied is only in this process until the next turn
    // writes its branch; the first init clears the marker then.
    this.cutPending = this.resumeAt !== null;
    this.resumeAt = null;
    this.freshConversation = null;
    this.consuming = this.consume(handle).catch((err) => this.finish(`SDK stream consumer failed: ${err}`));
  }

  /** Confirm a fresh session with the control channel, bounded: a CLI that
   *  never answers leaves the session with neither `ready` nor `ended`, so
   *  past the deadline it is ended with a reason the phone can show. */
  private probe(handle: SdkSessionHandle): void {
    const timer = setTimeout(() => {
      if (!this.ready) this.finish(`SDK session did not respond within ${PROBE_TIMEOUT_MS / 1000}s`);
    }, PROBE_TIMEOUT_MS);
    timer.unref?.();
    handle.probeReady().then(
      () => {
        clearTimeout(timer);
        this.markReady();
      },
      (err) => {
        clearTimeout(timer);
        if (!this.ready) this.finish(`SDK session did not respond: ${err}`);
      },
    );
  }

  private markReady(): void {
    if (this.ready || this.ended) return;
    this.ready = true;
    // A session started on the default model says which one it is, so it is
    // never listed with no model at all.
    if (!this.params.model && this.model) this.ctx.emit({ type: 'info', model: this.model });
    this.ctx.emit({ type: 'ready' });
  }

  private finish(error?: string, resumeLost = false): void {
    if (this.ended) return;
    this.ended = true;
    this.dropLiveText();
    void Promise.resolve(this.handle?.end()).catch(() => {});
    // The reason can be an SDK error quoting the CLI's stderr tail; it
    // travels to the phone, so no credential value may survive in it.
    const safe = error === undefined ? undefined : redactSecrets(error, this.secrets);
    this.ctx.emit({ type: 'ended', ...(safe ? { error: safe } : {}), ...(resumeLost ? { resumeLost } : {}) });
  }

  private async consume(handle: SdkSessionHandle): Promise<void> {
    try {
      for await (const msg of handle.messages()) {
        // A query a revert has replaced is told to stop; its stream ending
        // (or erroring) is that intent, and its late messages are not the
        // session's any more.
        if (this.ended || this.replacing || this.handle !== handle) return;
        this.messages++;
        await this.handleMessage(msg);
      }
    } catch (err) {
      if (this.ended || this.replacing || this.handle !== handle) return;
      if (!this.ready) {
        this.finish(`SDK stream error before the session was confirmed: ${err}`);
        return;
      }
      this.finish(String(err), this.isResumeLost(err));
      return;
    }
    if (this.ended || this.replacing || this.handle !== handle) return;
    this.finish(this.ready ? undefined : 'SDK stream closed before the session was confirmed');
  }

  /**
   * Is this stream error the SDK refusing the conversation we asked it to
   * resume? The error text alone cannot say: the SDK's error carries the
   * tail of the CLI's stderr, which hooks, MCP servers and the agent's own
   * shell commands also write to, so "no conversation found" can appear in
   * an error whose real cause is an OOM kill or a network blip. A false
   * positive makes the bridge drop a LIVE conversation for good, so the
   * phrase only counts when the structure agrees: a resume was asked for,
   * the spawn produced no message at all, and the error names that exact id.
   */
  private isResumeLost(err: unknown): boolean {
    const target = this.resumeTarget;
    if (!target || this.messages > 0) return false;
    const text = String(err);
    return /no conversation found/i.test(text) && text.includes(target);
  }

  private async handleMessage(msg: SdkMessage): Promise<void> {
    const hookAsk = hookAskOf(msg);
    if (hookAsk) this.hookAsks = [...this.hookAsks.slice(-7), hookAsk];

    // The streamed reply: deltas are coalesced, never shown as entries.
    if (msg.type === 'stream_event') {
      for (const delta of this.blocks.streamEvent(msg as SdkPartialAssistantMessage)) this.partials.delta(delta);
      return;
    }

    if (msg.type === 'auth_status') {
      const auth = msg as SdkAuthStatusMessage;
      if (!auth.error) return;
      const reason = redactSecrets(auth.error, this.secrets);
      this.ctx.log(`[claude] auth error for ${this.ctx.sessionId}: ${reason}`);
      if (!this.ready) {
        this.finish(`Authentication failed: ${reason}`);
        return;
      }
      this.entries([{ entryType: 'notice', kind: 'auth_error', text: `Authentication failed: ${reason}`, timestamp: new Date().toISOString() }]);
      return;
    }

    if (msg.type === 'system' && (msg as { subtype?: string }).subtype === 'init') {
      const init = msg as SdkSystemMessage;
      // Keep the reported mode when it is one of ours; Claude Code's
      // non-prompting modes the catalog does not list (bypassPermissions and
      // friends) are the auto-approve mode.
      const reported = String(init.permissionMode ?? '');
      this.mode = isMode(reported) ? reported : AUTO_APPROVE_MODE;
      // The model the SDK actually RESOLVED — a session started on the
      // default model otherwise reports none at all.
      for (const name of init.terminal_slash_commands ?? []) this.terminalCommands.add(name);
      this.plugins = (init.plugins ?? []).filter((p) => typeof p?.name === 'string' && typeof p.path === 'string');
      // `init` names the model as it was sent, with the `[1m]` marker the
      // facade adds for the 1M window: the same model as the catalog id the
      // session asked for, which is what the phone matches against its list.
      const initModel = typeof init.model === 'string' ? withoutContextMarker(init.model) : '';
      const modelChanged = initModel !== '' && modelKey(initModel) !== modelKey(this.model ?? '');
      if (modelChanged) this.model = initModel;
      // The id the CLI actually uses for this conversation — the id a revert
      // reads its stored transcript by and cuts it with.
      if (typeof init.session_id === 'string' && init.session_id !== '') this.conversation = init.session_id;
      // The first turn after a cut has appended its message on the kept
      // branch, so the transcript now carries the cut by itself.
      if (this.cutPending && this.conversation) {
        this.cutPending = false;
        forgetRevertCut(this.conversation, this.params.cwd);
      }
      this.ctx.emit({
        type: 'info',
        nativeSessionId: init.session_id,
        mode: this.mode,
        ...(modelChanged ? { model: initModel } : {}),
      });
      this.markReady();
    }

    if (msg.type === 'system' && (msg as { subtype?: string }).subtype === 'session_state_changed') {
      this.sawStateEvents = true;
      const state = (msg as unknown as { state: string }).state === 'idle' ? 'idle' : 'running';
      this.setTurn(state);
    } else if (msg.type === 'result' && !this.sawStateEvents && this.turn === 'running') {
      this.setTurn('idle');
    }

    if (msg.type === 'result') this.onResult(msg as { modelUsage?: Record<string, { contextWindow?: number }> });
    // Each step of a turn grows the context, so the meter follows the steps
    // rather than waiting for the turn's end. A sub-agent's messages live in
    // its own context and leave this one as it was.
    if (msg.type === 'assistant' && !(msg as SdkAssistantMessage).parent_tool_use_id) this.refreshContext();

    if (msg.type === 'assistant') {
      for (const block of (msg as SdkAssistantMessage).message.content) {
        if (block.type !== 'tool_use' || (block.name !== 'Task' && block.name !== 'Agent')) continue;
        const sub = (block.input as Record<string, unknown> | undefined)?.subagent_type;
        if (typeof sub === 'string' && sub) this.lastSubagentType = sub;
      }
    }
    const entries = sdkMessageToEntries(msg, this.translate, this.blocks);
    // A completing `text` entry replaces its live row whole: anything the part
    // still held unsent is dropped, never sent.
    for (const entry of entries) if (entry.part) this.partials.complete(entry.part);
    this.entries(entries);
  }

  /** The API's own context window for this session (`modelUsage` is keyed
   *  by the resolved model id; sub-agents may run other models, so the main
   *  model wins, else the largest), then the SDK's context-usage meter. */
  private onResult(result: { modelUsage?: Record<string, { contextWindow?: number }> }): void {
    const modelUsage = result.modelUsage;
    if (modelUsage) {
      const cw = (this.model && modelUsage[this.model]?.contextWindow)
        || Math.max(0, ...Object.values(modelUsage).map((u) => u?.contextWindow ?? 0));
      if (cw > 0 && cw !== this.contextWindow) {
        this.contextWindow = cw;
        this.ctx.emit({ type: 'info', contextWindow: cw });
      }
      // The 1M-context beta is requested for every Sonnet/Opus session, but a
      // gateway at ANTHROPIC_BASE_URL can silently drop it; a plain-tier
      // window here is the one place that is provable. Logged once.
      if (!this.loggedContextMismatch && cw > 0 && cw <= PLAIN_CONTEXT_WINDOW && modelSupports1mContext(this.model)) {
        this.loggedContextMismatch = true;
        this.ctx.log(
          `[claude] session ${this.ctx.sessionId} requested the 1M-context beta for model "${this.model}" ` +
            `but the API reported a ${cw}-token window — the beta was likely not honored. If this bridge ` +
            'routes through a gateway or router, verify it forwards the "anthropic-beta: context-1m-2025-08-07" header.',
        );
      }
    }
    this.refreshContext();
  }

  /** Asks for the context meter, one request at a time: the SDK sends a
   *  step's content blocks as separate messages, so asks arriving while one
   *  is in flight fold into a single follow-up that reads the latest. */
  private refreshContext(): void {
    if (this.contextRefresh !== 'idle') {
      this.contextRefresh = 'again';
      return;
    }
    this.contextRefresh = 'running';
    void this.refreshContextUsage().finally(() => {
      const again = this.contextRefresh === 'again';
      this.contextRefresh = 'idle';
      if (again && !this.ended) this.refreshContext();
    });
  }

  private async refreshContextUsage(): Promise<void> {
    const usage = await this.handle?.getContextUsage().catch(() => null);
    if (!usage || this.ended) return;
    const pct = typeof usage.percentage === 'number' && isFinite(usage.percentage)
      ? Math.max(0, Math.min(100, Math.round(usage.percentage)))
      : undefined;
    const cw = usage.contextWindow;
    const changedPct = pct !== undefined && pct !== this.contextPercentage;
    const changedCw = cw !== undefined && cw > 0 && cw !== this.contextWindow;
    if (changedPct) this.contextPercentage = pct;
    if (changedCw) this.contextWindow = cw;
    if (changedPct || changedCw) {
      this.ctx.emit({
        type: 'info',
        ...(changedPct ? { contextPercentage: pct } : {}),
        ...(changedCw ? { contextWindow: cw } : {}),
      });
    }
  }

  private setTurn(state: 'idle' | 'running'): void {
    if (this.ended) return;
    this.turn = state;
    // The turn is over: any live row left over is dropped here (nothing
    // will complete it), and no part timer outlives the turn.
    if (state === 'idle') this.dropLiveText();
    this.ctx.emit({ type: 'turn', state });
  }

  /** Drop every streamed part: the turn or session they belonged to is over,
   *  so no timer may fire later and no text from it may reach the phone. */
  private dropLiveText(): void {
    this.partials.reset();
    this.blocks.reset();
  }

  private entries(entries: OutputEntry[]): void {
    if (entries.length > 0 && !this.ended) this.ctx.emit({ type: 'entries', entries });
  }

  /**
   * The SDK's permission callback. Order:
   *  1. AskUserQuestion → the user's answers
   *  2. EnterPlanMode → allowed; the session is now planning
   *  3. a PreToolUse hook asked → the user decides, whatever the mode: the
   *     hook asks every time, so there is no "always" choice
   *  4. auto-approve mode → allowed
   *  5. a narrow benign write into Claude Code's plan directory → allowed
   *  6. ExitPlanMode → plan approval
   *  7. anything else → the user decides
   */
  private readonly canUseTool: SdkCanUseTool = async (toolName, rawInput, options) => {
    const input = (rawInput ?? {}) as Record<string, unknown>;
    const requestId = options.toolUseID;

    if (toolName === 'AskUserQuestion') return this.askQuestions(requestId, input);

    if (toolName === 'EnterPlanMode') {
      this.setMode('plan');
      return { behavior: 'allow', updatedInput: input };
    }

    const reason = options.decisionReason ? plainText(options.decisionReason) : undefined;
    const hook = this.takeHookAsk(reason);

    // `updatedInput` on an allow is the input the tool runs with: every allow
    // here echoes the call's own input, so what runs is what the model asked
    // for (and what the phone showed), never an empty replacement.
    if (!hook && this.mode === AUTO_APPROVE_MODE) return { behavior: 'allow', updatedInput: input };

    // A plan sub-agent's `mkdir -p ~/.claude/plans` would otherwise block on
    // the phone and can deadlock the whole session.
    if (!hook && isBenignPlanDirWrite(toolName, input)) {
      this.ctx.log(`[claude] auto-allowed benign plans-dir write in ${this.ctx.sessionId}: ${toolName}`);
      return { behavior: 'allow', updatedInput: input };
    }

    if (toolName === 'ExitPlanMode') return this.approvePlan(requestId, input);

    const locations = toolLocations(input);
    const call = claudeTool(toolName, input, this.reportUnknownTool);
    const hookPlugin = hook ? hookPluginOf(toolName, this.plugins, this.settingsFiles()) : undefined;
    // The SDK's own prompt sentence, when it sent one, describes the call.
    const description = options.description ?? options.title;
    const outcome = await this.ctx.requestPermission({
      requestId,
      toolName,
      kind: call.kind,
      title: call.title,
      ...(description ? { description } : {}),
      locations,
      options: hook ? [PERMISSION_ALLOW, PERMISSION_DENY] : [PERMISSION_ALLOW, PERMISSION_ALLOW_ALWAYS, PERMISSION_DENY],
      ...(reason ? { reason } : {}),
      ...(hook ? { hook: hook.name } : {}),
      ...(hookPlugin ? { hookPlugin } : {}),
      ...(options.agentID ? { subagent: this.lastSubagentType ? { label: this.lastSubagentType } : {} } : {}),
    });
    if (outcome.outcome === 'cancelled') return { behavior: 'deny', message: outcome.reason };
    if (outcome.optionId === PERMISSION_ALLOW.id) return { behavior: 'allow', updatedInput: input };
    if (outcome.optionId === PERMISSION_ALLOW_ALWAYS.id) {
      // "Always allow" persists as a project allow rule, so it holds across sessions.
      const rule: SdkPermissionUpdate = {
        type: 'addRules',
        rules: [{ toolName }],
        behavior: 'allow',
        destination: 'projectSettings',
      };
      return { behavior: 'allow', updatedInput: input, updatedPermissions: [rule] };
    }
    return { behavior: 'deny', message: USER_DENIED };
  };

  /** The settings files whose hooks this session runs besides its
   *  plugins': the user's, the project's and the project's local ones. */
  private settingsFiles(): string[] {
    const configDir = process.env.CLAUDE_CONFIG_DIR?.trim() || path.join(os.homedir(), '.claude');
    const project = path.join(this.params.cwd, '.claude');
    return [path.join(configDir, 'settings.json'), path.join(project, 'settings.json'), path.join(project, 'settings.local.json')];
  }

  /** The hook ask `reason` belongs to, removed from those waiting. */
  private takeHookAsk(reason: string | undefined): HookAsk | undefined {
    const i = this.hookAsks.findIndex((h) => h.reason === reason);
    return i < 0 ? undefined : this.hookAsks.splice(i, 1)[0];
  }

  /**
   * AskUserQuestion answers go back in `updatedInput.answers`, keyed by the
   * FULL question text (the SDK's result builder looks them up that way —
   * keyed by the short header, it crashes), alongside the original input.
   * The tool takes one string per question: the chosen labels joined by
   * ", ", or what the user typed.
   */
  private async askQuestions(requestId: string, input: Record<string, unknown>): Promise<SdkPermissionResult> {
    const questions = Array.isArray(input.questions) ? (input.questions as Array<Record<string, unknown>>) : [];
    const specs = questions.map((q) => ({
      question: typeof q.question === 'string' ? q.question : '',
      ...(typeof q.header === 'string' && q.header ? { header: q.header } : {}),
      options: (Array.isArray(q.options) ? (q.options as Array<Record<string, unknown>>) : []).map((o) => ({
        label: typeof o.label === 'string' ? o.label : '',
        ...(typeof o.description === 'string' && o.description ? { description: o.description } : {}),
      })),
      ...(q.multiSelect === true ? { multiSelect: true } : {}),
    }));
    const outcome = await this.ctx.askQuestion(requestId, specs);
    if (outcome.outcome === 'cancelled') return { behavior: 'deny', message: outcome.reason };
    const answers: Record<string, string> = {};
    specs.forEach((q, i) => {
      const reply = outcome.answers[i];
      answers[q.question] = reply === undefined ? '' : reply.type === 'selected' ? reply.labels.join(', ') : reply.text;
    });
    return { behavior: 'allow', updatedInput: { ...input, answers } };
  }

  /** Every option but `revise` approves the plan and continues in the mode
   *  it names; `revise` keeps the agent planning, with the user's feedback
   *  as the refusal's message when they sent some (else it arrives as their
   *  next prompt). */
  private async approvePlan(requestId: string, input: Record<string, unknown>): Promise<SdkPermissionResult> {
    const outcome = await this.ctx.requestPlanApproval(requestId, PLAN_APPROVAL_OPTIONS, PLAN_REVISE);
    if (outcome.outcome === 'cancelled') return { behavior: 'deny', message: outcome.reason };
    if (outcome.optionId === PLAN_REVISE || !isMode(outcome.optionId)) {
      const feedback = outcome.feedback?.trim();
      return { behavior: 'deny', message: feedback ? `${KEEP_PLANNING_WITH_FEEDBACK}\n\n${feedback}` : KEEP_PLANNING };
    }
    const mode = outcome.optionId;
    // After the approval resolves: the SDK leaves plan mode on its own
    // answer, then the chosen mode is applied on top.
    queueMicrotask(() => {
      void this.handle?.setPermissionMode(mode).then(
        () => this.setMode(mode),
        (err) => this.ctx.log(`[claude] could not switch ${this.ctx.sessionId} to ${mode}: ${redactSecrets(String(err), this.secrets)}`),
      );
    });
    return { behavior: 'allow', updatedInput: input };
  }

  private setMode(mode: string): void {
    if (this.mode === mode) return;
    this.mode = mode;
    if (!this.ended) this.ctx.emit({ type: 'info', mode });
  }

  prompt(text: string): void {
    if (this.ended) return;
    if (this.handle) this.handle.pushInput(text);
    else this.queuedInput.push(text);
    // Turn-state fallback until the SDK sends its own state events: a turn
    // runs from the moment input is handed over until its `result`.
    if (!this.sawStateEvents && this.turn !== 'running') this.setTurn('running');
  }

  async interrupt(): Promise<void> {
    // The interrupted turn's remaining text is dropped rather than left to
    // keep arriving. Its parts' keys are kept: the entries it still delivers
    // name the part they complete, which is what replaces each live row.
    this.partials.reset();
    await this.handle?.interrupt();
  }

  async stopTask(taskId: string): Promise<void> {
    if (!this.handle || this.ended) throw new Error('the session is not running');
    await this.handle.stopTask(taskId);
  }

  /**
   * Take the session back to before `point`'s prompt.
   *
   * Claude Code's file checkpoints restore what its Edit/Write calls
   * changed — not what a shell command did (`revertShell` is false) — and a
   * query resumed up to the message before the prompt drops that prompt and
   * everything after it. The cut persists: a later plain resume of the same
   * conversation starts at the kept message, so a bridge restart does not
   * bring the reverted turns back. At the first prompt there is no message
   * before it, so the conversation starts over under a new id, reported at
   * once as `info.nativeSessionId`. Called only while the turn is idle.
   */
  async revert(point: RevertPoint): Promise<string[]> {
    if (this.ended) throw new Error('The session is not running.');
    if (this.replacing) throw new Error('The session is already reverting.');
    const handle = this.handle;
    const conversation = this.conversation;
    if (!handle || !conversation) throw new Error('This session has no conversation to revert yet.');
    const messages = await this.options.facade.sessionMessages(conversation, this.params.cwd);
    const at = findForkPrompt(messages, promptText, point);
    if (at < 0) throw new Error(revertPointMissing(point));
    const prompt = messages[at]!;
    let restored: string[];
    try {
      // The dry run names the files the restore touches, and a conversation
      // stored without file checkpoints answers `canRewind: false` here.
      const preview = await handle.rewindFiles(prompt.uuid, { dryRun: true });
      if (!preview.canRewind) throw new Error(preview.error ?? 'Claude Code kept no file checkpoint for that prompt.');
      restored = preview.filesChanged ?? [];
      const rewound = await handle.rewindFiles(prompt.uuid);
      if (!rewound.canRewind) throw new Error(rewound.error ?? 'Claude Code could not restore the files for that prompt.');
    } catch (err) {
      // The SDK's error can quote the CLI's stderr, which may carry the
      // environment; the reason travels to the phone, so redact it.
      throw new Error(redactSecrets(err instanceof Error ? err.message : String(err), this.secrets));
    }
    this.replacing = true;
    try {
      // Cut the conversation at the message before the prompt. At the first
      // prompt there is none: start a conversation of its own under a new id.
      const before = at > 0 ? messages[at - 1]!.uuid : null;
      this.resumeTarget = before ? conversation : null;
      this.resumeAt = before;
      this.freshConversation = before ? null : randomUUID();
      if (before) {
        // The CLI writes the truncating resume's branch on the next turn;
        // until then a restart would resume the reverted turns. The marker
        // is what a restart reads (see pendingRevertCut).
        const last = messages[messages.length - 1]!.uuid;
        if (!rememberRevertCut(conversation, this.params.cwd, { at: before, last })) {
          this.ctx.log(
            `[claude] could not remember the revert cut for ${conversation}; a restart before the next prompt would resume the reverted turns`,
          );
        }
      } else {
        // The conversation is abandoned for a fresh one below.
        forgetRevertCut(conversation, this.params.cwd);
      }
      await handle.end();
      // The old CLI may still be writing the transcript; wait for it to go
      // (bounded, as a wedged CLI must not hold the reply).
      const running = this.consuming;
      if (running) {
        let timer: NodeJS.Timeout | undefined;
        const timeout = new Promise<void>((resolve) => (timer = setTimeout(resolve, CLI_EXIT_WAIT_MS)));
        await Promise.race([running, timeout]);
        clearTimeout(timer);
      }
      // The session may have been ended while the old query shut down.
      if (!this.ended) {
        try {
          this.spawn(buildClaudeEnv(this.params), this.resolvedClaudePath, true);
        } catch (err) {
          // The old query is gone and no new one runs: end the session, so
          // the bridge starts it again. A cut at a message holds across that
          // (the marker above); a fresh start does not, as the new id was
          // never announced — that revert did not happen.
          const why = redactSecrets(err instanceof Error ? err.message : String(err), this.secrets);
          this.finish(`The session could not continue after the revert: ${why}`);
          if (!before) throw new Error(`Could not revert: ${why}`);
        }
      }
    } finally {
      this.replacing = false;
    }
    return restored;
  }

  /** Before the query is spawned (the binary still installing), a change is
   *  kept and applied at the spawn. */
  async setOption(option: SessionOption, value: string): Promise<void> {
    if (this.ended) throw new Error('the session is not running');
    switch (option) {
      case 'mode':
        if (!isMode(value)) throw new Error(`Claude Code has no mode '${value}'`);
        await this.handle?.setPermissionMode(value);
        this.mode = value;
        return;
      case 'effort':
        if (!isEffort(value)) throw new Error(`Claude Code has no effort level '${value}'`);
        await this.handle?.setEffort(value);
        this.effort = value;
        return;
      case 'model': {
        const refused = this.params.provider
          ? unsupportedModelReason(value, [], this.params.provider)
          : this.options.checkModel?.(value);
        if (refused) throw new Error(refused);
        await this.handle?.setModel(value);
        this.model = value;
        return;
      }
    }
  }

  /** The `/usage` snapshot. The SDK method is experimental, so anything
   *  unexpected yields null rather than a guess. */
  /** Asked of the CLI each time — its list tracks plugins and skills that
   *  appear while the session runs. Names starting with `_` are the CLI's
   *  internal entry points, not commands a person types. */
  async listCommands(): Promise<SlashCommand[]> {
    if (!this.handle || this.ended) return [];
    const commands = (await this.handle.supportedCommands()) ?? [];
    return commands
      .filter((c) => !c.name.startsWith('_') && !this.terminalCommands.has(c.name))
      .map((c) => slashCommand(c.name, c.description, c.argumentHint));
  }

  async mcpStatus(): Promise<SessionMcpState> {
    if (!this.handle || this.ended) throw new Error('The session is not running.');
    const servers = await this.handle.mcpServerStatus();
    if (servers === null) throw new Error('This Claude Code cannot report its MCP servers.');
    return {
      servers: servers.map((s) => ({
        name: s.name,
        status: mcpStatus(s.status),
        ...(s.error ? { error: s.error } : {}),
        ...(s.tools !== undefined && s.status === 'connected' ? { tools: s.tools } : {}),
      })),
      toggles: true,
      projectWide: false,
    };
  }

  async toggleMcp(name: string, enabled: boolean): Promise<SessionMcpState> {
    if (!this.handle || this.ended) throw new Error('The session is not running.');
    await this.handle.toggleMcpServer(name, enabled);
    return this.mcpStatus();
  }

  /** The plan's limits and the session's cost, and what fills its context
   *  window — either may be missing when the CLI cannot say. */
  async getUsage(): Promise<UsageData | null> {
    if (!this.handle || this.ended) return null;
    const [usage, context] = await Promise.all([
      this.handle.getUsageSnapshot().then(
        (raw) => (raw === null || raw === undefined ? null : normalizeUsage(raw)),
        (err) => {
          this.ctx.log(`[claude] usage failed for ${this.ctx.sessionId}: ${redactSecrets(String(err), this.secrets)}`);
          return null;
        },
      ),
      this.handle.getContextUsage().then((res) => contextBreakdown(res?.details), () => undefined),
    ]);
    if (!usage && !context) return null;
    return { ...(usage ?? { available: false, windows: [], fetchedAt: new Date().toISOString() }), ...(context ? { context } : {}) };
  }

  async end(): Promise<void> {
    this.ended = true;
    await this.handle?.end();
    // Aborting does not wait for the CLI to exit, and until it has it may
    // still write to the conversation's transcript — which would bring a
    // deleted conversation back. Bounded: a wedged CLI must not hold up the
    // reply.
    if (this.consuming) {
      let timer: NodeJS.Timeout | undefined;
      const timeout = new Promise<void>((resolve) => (timer = setTimeout(resolve, CLI_EXIT_WAIT_MS)));
      await Promise.race([this.consuming, timeout]);
      clearTimeout(timer);
    }
  }
}

/** How long ending a session waits for its CLI to exit. */
const CLI_EXIT_WAIT_MS = 5_000;

export class ClaudeDriver implements Driver {
  /** The on-demand install in progress or done; dropped when it fails, so
   *  the next session tries again (a bridge started offline recovers). */
  private install: Promise<string> | null = null;
  /** The last non-empty model list — what a requested model is checked
   *  against. Empty until one has been fetched. */
  private knownModels: SdkModelDescriptor[] = [];
  /** Sessions a plugin change is announced to; ended ones are dropped. */
  private readonly sessions = new Set<ClaudeSession>();
  readonly plugins?: PluginManager;
  readonly mcp?: McpManager;

  constructor(private readonly options: ClaudeDriverDeps) {
    // Start at once, so the binary is usually in place by the first session.
    if (options.installClaude) void this.claudePath();
    if (options.discoverModels) void this.listModels().catch(() => {});
    if (options.managePlugins) {
      const run = options.runCli ?? execCli(() => this.cliPath());
      this.plugins = new ClaudePlugins(run, () => this.reloadPlugins());
    }
    if (options.manageMcp) {
      // Reloading plugins also reloads the MCP servers a session loads.
      this.mcp = new ClaudeMcp(options.runCli ?? execCli(() => this.cliPath()), () => this.reloadPlugins());
    }
  }

  version(): Promise<string | undefined> {
    return this.options.readVersion?.() ?? Promise.resolve(undefined);
  }

  /** The binary plugin commands run: the one sessions use, waiting for an
   *  install in progress. */
  private async cliPath(): Promise<string> {
    const path = await this.claudePath();
    if (!path) throw new Error('Claude Code is not installed on this machine.');
    return path;
  }

  private async reloadPlugins(): Promise<void> {
    for (const session of [...this.sessions]) {
      if (session.isEnded) this.sessions.delete(session);
      else await session.reloadPlugins().catch(() => {});
    }
  }

  private claudePath(): string | Promise<string> | undefined {
    const { claudePath, installClaude } = this.options;
    if (claudePath !== undefined || !installClaude) return claudePath;
    if (!this.install) {
      const attempt = installClaude();
      this.install = attempt;
      attempt.catch(() => {
        if (this.install === attempt) this.install = null;
      });
    }
    return this.install;
  }

  info(): AgentInfo {
    return {
      id: CLAUDE_CODE_AGENT_ID,
      displayName: 'Claude Code',
      modes: CLAUDE_MODES,
      efforts: CLAUDE_EFFORTS,
      defaultMode: DEFAULT_MODE,
      defaultEffort: DEFAULT_EFFORT,
      supports: {
        models: true,
        usage: true,
        providers: true,
        interrupt: true,
        // Claude Code folds a message pushed mid-turn into the turn between tool rounds.
        steer: true,
        // `forkSession` copies a stored conversation up to a message.
        fork: true,
        // File checkpoints plus a resume cut at the message before the
        // prompt. They cover the agent's own file edits only; a shell
        // command's changes are not tracked.
        revert: true,
        revertShell: false,
        commands: true,
        plugins: this.plugins !== undefined,
        mcp: this.mcp !== undefined,
        tasks: true,
      },
      credentials: [{ id: ANTHROPIC_API_KEY_CREDENTIAL, label: 'Anthropic API key', envVar: 'ANTHROPIC_API_KEY' }],
      style: CLAUDE_STYLE,
    };
  }

  startSession(params: StartSession, ctx: SessionContext): DriverSession {
    if (params.mode !== undefined && params.mode !== null && !isMode(params.mode)) {
      throw new Error(`Claude Code has no mode '${params.mode}'`);
    }
    if (params.effort !== undefined && params.effort !== null && !isEffort(params.effort)) {
      throw new Error(`Claude Code has no effort level '${params.effort}'`);
    }
    // A resumed conversation already ran on its model; only a new start is
    // checked.
    const refused = params.model && !params.resume ? unsupportedModelReason(params.model, this.knownModels, params.provider) : undefined;
    if (refused) throw new Error(refused);
    const claudePath = this.claudePath();
    const session = new ClaudeSession(params, ctx, {
      facade: this.options.facade,
      ...(claudePath !== undefined ? { claudePath } : {}),
      checkModel: (model) => unsupportedModelReason(model, this.knownModels),
    });
    session.start();
    for (const s of this.sessions) if (s.isEnded) this.sessions.delete(s);
    this.sessions.add(session);
    return session;
  }

  async listModels(): Promise<{ models: ModelEntry[]; defaultModel: string }> {
    const models = await this.options.facade.supportedModels(this.options.discoverModels ? await this.discovery() : undefined);
    if (models.length > 0) this.knownModels = models;
    return {
      models: models.map((m) => ({ id: m.id, ...(m.label ? { label: m.label } : {}), ...(m.provider ? { provider: m.provider } : {}) })),
      defaultModel: DEFAULT_MODEL,
    };
  }

  /** A discovery session needs the binary: it waits for an install in
   *  progress, and after a failed one leaves the SDK to find its own. */
  private async discovery(): Promise<ModelDiscoveryOptions> {
    const path = await Promise.resolve(this.claudePath()).catch(() => undefined);
    return path ? { pathToClaudeCodeExecutable: path } : {};
  }

  /** Check an API key with the smallest possible request. A network error
   *  answers undefined rather than reporting the key invalid. */
  async checkCredential(credential: string, value: string): Promise<boolean | undefined> {
    if (credential !== ANTHROPIC_API_KEY_CREDENTIAL || !this.options.httpPost) return undefined;
    try {
      const res = await this.options.httpPost(
        'https://api.anthropic.com/v1/messages',
        { 'x-api-key': value, 'anthropic-version': '2023-06-01', 'content-type': 'application/json' },
        JSON.stringify({ model: 'claude-haiku-4-5-20251001', max_tokens: 1, messages: [{ role: 'user', content: 'hi' }] }),
      );
      return res.status !== 401 && res.status !== 403;
    } catch {
      return undefined;
    }
  }

  /** A profile's endpoint is Claude Code's Anthropic API: a session on it
   *  posts to its Messages API. */
  async checkProvider(provider: ProviderBinding, model: string): Promise<boolean | undefined> {
    return this.options.providerHttp ? checkToken(ANTHROPIC_API, provider, model, this.options.providerHttp.post) : undefined;
  }

  async listProviderModels(baseUrl: string, token: string): Promise<EndpointModel[]> {
    if (!this.options.providerHttp) throw new Error('this host reads no provider endpoints');
    return listModels(ANTHROPIC_API, baseUrl, token, this.options.providerHttp.get);
  }

  async deleteConversation(conversationId: string, cwd: string): Promise<void> {
    await this.options.facade.deleteSession(conversationId, cwd);
    forgetRevertCut(conversationId, cwd);
  }
}

interface HookAsk {
  /** As Claude Code names it: `PreToolUse:Bash`. */
  name: string;
  reason?: string;
}

/** A PreToolUse hook's "ask", from its `hook_response` message. */
export function hookAskOf(msg: SdkMessage): HookAsk | undefined {
  const m = msg as { type?: string; subtype?: string; hook_event?: string; hook_name?: string; output?: string; outcome?: string };
  if (m.type !== 'system' || m.subtype !== 'hook_response' || m.hook_event !== 'PreToolUse' || m.outcome !== 'success') return undefined;
  for (const line of (m.output ?? '').trim().split('\n').reverse()) {
    try {
      const out = (JSON.parse(line) as { hookSpecificOutput?: { permissionDecision?: unknown; permissionDecisionReason?: unknown } })
        .hookSpecificOutput;
      if (out?.permissionDecision !== 'ask') return undefined;
      const reason = typeof out.permissionDecisionReason === 'string' && out.permissionDecisionReason.trim()
        ? plainText(out.permissionDecisionReason)
        : undefined;
      return { name: m.hook_name || 'PreToolUse', ...(reason ? { reason } : {}) };
    } catch {
      // not the hook's JSON line
    }
  }
  return undefined;
}

/** `text` without terminal escapes, trimmed. */
function plainText(text: string): string {
  return text.replace(/\u001b\[[0-9;?]*[ -\/]*[@-~]/g, '').trim();
}

/** A stored message's text when it is a prompt the user sent, else undefined. */
function promptText(message: SdkStoredMessage): string | undefined {
  if (message.type !== 'user' || message.parent_tool_use_id !== null) return undefined;
  const content = (message.message as { content?: unknown } | null)?.content;
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return undefined;
  const blocks = content as Array<{ type?: unknown; text?: unknown }>;
  if (blocks.some((b) => b.type === 'tool_result')) return undefined;
  const texts = blocks.filter((b) => b.type === 'text' && typeof b.text === 'string').map((b) => b.text as string);
  return texts.length > 0 ? texts.join('\n') : undefined;
}
