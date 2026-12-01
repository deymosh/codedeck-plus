/**
 * The agent host: routes driver-protocol frames between the bridge (stdio)
 * and the drivers.
 *
 * Invariants it keeps so drivers do not have to:
 * - every bridge request gets exactly one reply (its typed reply or
 *   `error`), even when a driver throws;
 * - a session's events reach the bridge only after `start-session` was
 *   acknowledged, and never after its `ended` or an `end-session`;
 * - a request the host sent is settled exactly once — by the bridge's reply,
 *   or with `cancelled` when the host shuts down.
 */
import type { AccountManager, Driver, DriverSession, McpManager, PermissionRuleManager, PluginManager, SessionContext } from '../sdk/driver';
import type { Agents } from './agents';
import {
  DRIVER_PROTOCOL_VERSION,
  type BridgeFrame,
  type BridgeMessage,
  type HostMessage,
  type SelectOutcome,
  type SessionEvent,
} from '../sdk/types';

export interface HostIo {
  /** Write one frame (a single line, no trailing newline). */
  write(line: string): void;
  /** A diagnostic line (stderr — the bridge prefixes it into its log). */
  log(message: string): void;
}

type Reply = Extract<BridgeMessage, { kind: 'permission-outcome' | 'plan-outcome' | 'question-outcome' }>;

/** A request the host sends the bridge that a running session waits on. */
type SessionRequest = Extract<HostMessage, { kind: 'request-permission' | 'ask-question' | 'request-plan-approval' }>;

/** How long ending a session may take before the host stops waiting. A
 *  session that cannot be stopped — a wedged agent, a reply that never comes
 *  — must not hold end-session or the host's own shutdown open for ever. */
export const END_SESSION_TIMEOUT_MS = 15_000;

/** Why a request the session had outstanding was answered with nothing. */
const SESSION_ENDED_REASON = 'The session ended before it was answered.';

/** One request the host is waiting on, and what to answer it with if its
 *  session ends first. */
interface PendingRequest {
  settle: (reply: Reply | null) => void;
  sessionId: string;
  cancelled: Reply;
}

interface SessionSlot {
  agent: string;
  session: DriverSession | null;
  /** Events emitted before the start was acknowledged, flushed right after. */
  buffered: SessionEvent[] | null;
  closed: boolean;
}

/** Parse one line into a bridge frame. Only the envelope is checked: the
 *  bridge is the authoritative, trusted peer, and payloads are typed by the
 *  generated protocol. */
export function parseBridgeFrame(line: string): BridgeFrame | string {
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch (err) {
    return `malformed frame: ${err instanceof Error ? err.message : String(err)}`;
  }
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return 'malformed frame: not an object';
  const frame = value as { v?: unknown; id?: unknown; kind?: unknown; payload?: unknown };
  if (frame.v !== DRIVER_PROTOCOL_VERSION) return `driver protocol v${String(frame.v)} is not supported`;
  if (typeof frame.kind !== 'string') return 'malformed frame: no kind';
  if (typeof frame.payload !== 'object' || frame.payload === null) return 'malformed frame: no payload';
  if (frame.id !== undefined && frame.id !== null && typeof frame.id !== 'string') return 'malformed frame: bad id';
  return value as BridgeFrame;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export class AgentHost {
  private readonly sessions = new Map<string, SessionSlot>();
  /** Sessions an `end-session` is still stopping: what deleting their
   *  conversation waits for, since lines are handled concurrently. */
  private readonly ending = new Map<string, Promise<void>>();
  private readonly pending = new Map<string, PendingRequest>();
  private nextRequestId = 0;
  private shuttingDown = false;

  constructor(
    private readonly agents: Agents,
    private readonly io: HostIo,
    private readonly hostVersion: string,
  ) {
    agents.onChange = (agent) => {
      if (!this.shuttingDown) this.write(undefined, { kind: 'agent-changed', payload: { agent } });
    };
  }

  /** Handle one line from the bridge. Never rejects. */
  async handleLine(line: string): Promise<void> {
    if (line.trim() === '') return;
    const frame = parseBridgeFrame(line);
    if (typeof frame === 'string') {
      this.io.log(`[agent-host] dropped frame: ${frame}`);
      return;
    }
    const id = frame.id ?? undefined;
    const message = frame as unknown as BridgeMessage;
    if (isReply(message)) {
      const pending = id !== undefined ? this.pending.get(id) : undefined;
      if (!pending) {
        this.io.log(`[agent-host] reply ${message.kind} for unknown request ${String(id)}`);
        return;
      }
      this.pending.delete(id!);
      pending.settle(message);
      return;
    }
    if (id === undefined) {
      this.io.log(`[agent-host] request ${message.kind} without an id — ignored`);
      return;
    }
    if (message.kind === 'start-session') {
      // Synchronous from start to ack, so no other request's reply can slip
      // between them; the events the driver emitted meanwhile follow the ack.
      let slot: SessionSlot | undefined;
      try {
        slot = this.startSession(message.payload);
        this.reply(id, ack());
      } catch (err) {
        this.reply(id, { kind: 'error', payload: { message: errorText(err) } });
        return;
      }
      const buffered = slot.buffered ?? [];
      slot.buffered = null;
      for (const event of buffered) this.emit(message.payload.sessionId, slot, event);
      return;
    }
    try {
      this.reply(id, await this.handleRequest(message));
    } catch (err) {
      this.reply(id, { kind: 'error', payload: { message: errorText(err) } });
    }
  }

  /** End every session and settle every open request. Called on stdin EOF. */
  async shutdown(): Promise<void> {
    this.shuttingDown = true;
    for (const request of this.pending.values()) request.settle(null);
    this.pending.clear();
    const ends = [...this.sessions.entries()].map(([sessionId, slot]) => {
      slot.closed = true;
      this.cancelSessionRequests(sessionId);
      return bounded(slot.session?.end(), END_SESSION_TIMEOUT_MS);
    });
    this.sessions.clear();
    await Promise.all(ends);
    await this.agents.shutdown();
  }

  /** End every session of `agent`, telling the bridge why (it is being
   *  removed). */
  private async endSessionsOf(agent: string, reason: string): Promise<void> {
    const slots = [...this.sessions.entries()].filter(([, slot]) => slot.agent === agent);
    for (const [sessionId, slot] of slots) {
      this.emit(sessionId, slot, { type: 'ended', error: reason });
      this.cancelSessionRequests(sessionId);
    }
    await Promise.all(slots.map(([, slot]) => bounded(slot.session?.end(), END_SESSION_TIMEOUT_MS)));
  }

  private async handleRequest(message: BridgeMessage): Promise<HostMessage> {
    switch (message.kind) {
      case 'initialize':
        return {
          kind: 'initialized',
          payload: { hostVersion: this.hostVersion, agents: this.agents.list() },
        };
      case 'install-agent':
        this.agents.install(message.payload.agent);
        return ack();
      case 'remove-agent': {
        const { agent } = message.payload;
        await this.agents.remove(agent, (reason) => this.endSessionsOf(agent, reason));
        return ack();
      }
      case 'end-session': {
        const { sessionId } = message.payload;
        const slot = this.sessions.get(sessionId);
        this.sessions.delete(sessionId);
        // A card still on the phone has nobody to answer it now: settle it,
        // so the agent's driver can finish stopping the session.
        this.cancelSessionRequests(sessionId);
        if (slot) {
          slot.closed = true;
          const ending = bounded(slot.session?.end(), END_SESSION_TIMEOUT_MS);
          this.ending.set(sessionId, ending);
          void ending.finally(() => {
            if (this.ending.get(sessionId) === ending) this.ending.delete(sessionId);
          });
          await ending;
        }
        return ack();
      }
      case 'delete-conversation': {
        const { sessionId, agent, cwd, conversationId } = message.payload;
        // The agent must have stopped writing to the conversation first.
        if (this.sessions.has(sessionId)) throw new Error(`session ${sessionId} is still running`);
        await this.ending.get(sessionId);
        await this.driver(agent).deleteConversation?.(conversationId, cwd);
        return ack();
      }
      case 'prompt':
        this.session(message.payload.sessionId).prompt(message.payload.text);
        return ack();
      case 'interrupt':
        await this.session(message.payload.sessionId).interrupt();
        return ack();
      case 'stop-task': {
        const session = this.session(message.payload.sessionId);
        if (!session.stopTask) throw new Error('This agent cannot stop background tasks');
        await session.stopTask(message.payload.taskId);
        return ack();
      }
      case 'revert-session': {
        const { sessionId, text, occurrence } = message.payload;
        const session = this.session(sessionId);
        if (!session.revert) throw new Error('This agent cannot revert a session');
        const files = await session.revert({ text, occurrence });
        return { kind: 'reverted', payload: files.length > 0 ? { files } : {} };
      }
      case 'set-option':
        await this.session(message.payload.sessionId).setOption(message.payload.option, message.payload.value);
        return ack();
      case 'list-models': {
        const result = await this.driver(message.payload.agent).listModels();
        return {
          kind: 'models',
          payload: { models: result.models, ...(result.defaultModel ? { defaultModel: result.defaultModel } : {}) },
        };
      }
      case 'get-usage': {
        const usage = await this.session(message.payload.sessionId).getUsage();
        return { kind: 'usage', payload: usage ? { usage } : {} };
      }
      case 'list-plugins':
        return { kind: 'plugins', payload: await this.plugins(message.payload.agent).list(message.payload.available ?? false) };
      case 'plugin-action': {
        const { agent, action, target } = message.payload;
        return { kind: 'plugins', payload: await this.plugins(agent).act(action, target) };
      }
      case 'list-mcp':
        return { kind: 'mcp-servers', payload: await this.mcp(message.payload.agent).list() };
      case 'mcp-action': {
        const { agent, action, servers, names } = message.payload;
        return { kind: 'mcp-servers', payload: await this.mcp(agent).act(action, servers ?? [], names ?? []) };
      }
      case 'list-permission-rules':
        return { kind: 'permission-rules', payload: { rules: await this.permissionRules(message.payload.agent).list() } };
      case 'remove-permission-rules': {
        const { agent, ids } = message.payload;
        return { kind: 'permission-rules', payload: { rules: await this.permissionRules(agent).remove(ids) } };
      }
      case 'list-accounts': {
        const { agent, all } = message.payload;
        return { kind: 'accounts', payload: { accounts: await this.accounts(agent).list(all ?? false) } };
      }
      case 'account-action': {
        const { agent, account, change } = message.payload;
        const result = await this.accounts(agent).change(account, change, (end) => {
          if (!this.shuttingDown) this.write(undefined, { kind: 'account-sign-in-ended', payload: { agent, account, ...end } });
        });
        return 'accounts' in result
          ? { kind: 'accounts', payload: { accounts: result.accounts } }
          : { kind: 'account-sign-in', payload: result.signIn };
      }
      case 'session-mcp': {
        const session = this.session(message.payload.sessionId);
        if (!session.mcpStatus) throw new Error('this session has no MCP servers to show');
        return { kind: 'session-mcp', payload: await session.mcpStatus() };
      }
      case 'session-mcp-toggle': {
        const { sessionId, name, enabled } = message.payload;
        const session = this.session(sessionId);
        if (!session.toggleMcp) throw new Error('MCP servers cannot be switched in this session');
        return { kind: 'session-mcp', payload: await session.toggleMcp(name, enabled) };
      }
      case 'list-commands': {
        const commands = (await this.session(message.payload.sessionId).listCommands?.()) ?? [];
        return { kind: 'commands', payload: { commands } };
      }
      case 'list-personas': {
        const { agent, sessionId } = message.payload;
        if (sessionId !== undefined && sessionId !== null) {
          const session = this.session(sessionId);
          if (!session.listPersonas) throw new Error('this session has no personas to list');
          return { kind: 'personas', payload: { personas: await session.listPersonas() } };
        }
        const driver = this.driver(agent);
        if (!driver.listPersonas) throw new Error(`${driver.info().displayName} has no personas to list`);
        return { kind: 'personas', payload: { personas: await driver.listPersonas() } };
      }
      case 'check-credential': {
        const driver = this.driver(message.payload.agent);
        const valid = await driver.checkCredential?.(message.payload.credential, message.payload.value);
        return { kind: 'credential-checked', payload: valid === undefined ? {} : { valid } };
      }
      case 'check-provider': {
        const { agent, provider, model } = message.payload;
        const valid = await this.driver(agent).checkProvider?.(provider, model);
        return { kind: 'credential-checked', payload: valid === undefined ? {} : { valid } };
      }
      case 'list-provider-models': {
        const { agent, baseUrl, authToken } = message.payload;
        const driver = this.driver(agent);
        if (!driver.listProviderModels) throw new Error(`${driver.info().displayName} cannot read a provider's models`);
        const models = await driver.listProviderModels(baseUrl, authToken);
        return {
          kind: 'provider-models',
          payload: {
            models: models.map((m) => ({
              id: m.id,
              ...(m.label ? { label: m.label } : {}),
              ...(m.provider ? { provider: m.provider } : {}),
              ...(m.contextWindow !== undefined ? { contextWindow: m.contextWindow } : {}),
            })),
          },
        };
      }
      case 'set-providers': {
        const driver = this.driver(message.payload.agent);
        if (!driver.setProviders) throw new Error(`${driver.info().displayName} does not add provider profiles to its models`);
        const refused = await driver.setProviders(message.payload.providers);
        return { kind: 'providers-set', payload: { refused } };
      }
      default:
        throw new Error(`unsupported request ${(message as { kind: string }).kind}`);
    }
  }

  private startSession(params: Extract<BridgeMessage, { kind: 'start-session' }>['payload']): SessionSlot {
    const driver = this.agents.driver(params.agent);
    const reason = driver.info().unavailableReason;
    if (reason) throw new Error(reason);
    if (this.sessions.has(params.sessionId)) throw new Error(`session ${params.sessionId} is already running`);
    const slot: SessionSlot = { agent: params.agent, session: null, buffered: [], closed: false };
    this.sessions.set(params.sessionId, slot);
    try {
      slot.session = driver.startSession(params, this.contextFor(params.sessionId, slot));
    } catch (err) {
      this.sessions.delete(params.sessionId);
      throw err;
    }
    return slot;
  }

  private contextFor(sessionId: string, slot: SessionSlot): SessionContext {
    return {
      sessionId,
      emit: (event) => {
        if (slot.buffered) slot.buffered.push(event);
        else this.emit(sessionId, slot, event);
      },
      requestPermission: async (request) =>
        selectOutcome(await this.request({ kind: 'request-permission', payload: { sessionId, ...request } }), 'permission-outcome'),
      askQuestion: async (requestId, questions) => {
        const reply = await this.request({ kind: 'ask-question', payload: { sessionId, requestId, questions } });
        return reply?.kind === 'question-outcome' ? reply.payload : cancelled();
      },
      requestPlanApproval: async (requestId, options, revise) => {
        const reply = await this.request({
          kind: 'request-plan-approval',
          payload: { sessionId, requestId, options, ...(revise !== undefined ? { revise } : {}) },
        });
        return reply?.kind === 'plan-outcome' ? reply.payload : cancelled();
      },
      log: (line) => this.io.log(line),
    };
  }

  private emit(sessionId: string, slot: SessionSlot, event: SessionEvent): void {
    if (slot.closed) return;
    this.write(undefined, { kind: 'session-event', payload: { sessionId, event } });
    if (event.type === 'ended') {
      slot.closed = true;
      this.cancelSessionRequests(sessionId);
      if (this.sessions.get(sessionId) === slot) this.sessions.delete(sessionId);
    }
  }

  /** Send a request to the bridge; resolves with its reply, or null when the
   *  host shuts down first. */
  private request(message: SessionRequest): Promise<Reply | null> {
    if (this.shuttingDown) return Promise.resolve(null);
    const id = `h${++this.nextRequestId}`;
    return new Promise((resolve) => {
      this.pending.set(id, {
        settle: resolve,
        sessionId: message.payload.sessionId,
        cancelled: cancelledReply(message),
      });
      this.write(id, message);
    });
  }

  /** Answer whatever this session still has outstanding with a cancellation:
   *  the driver is waiting on those to answer its agent, and nobody can
   *  decide for a session that is ending. */
  private cancelSessionRequests(sessionId: string): void {
    for (const [id, pending] of [...this.pending]) {
      if (pending.sessionId !== sessionId) continue;
      this.pending.delete(id);
      pending.settle(pending.cancelled);
    }
  }

  private reply(id: string, message: HostMessage): void {
    this.write(id, message);
  }

  private write(id: string | undefined, message: HostMessage): void {
    this.io.write(JSON.stringify({ v: DRIVER_PROTOCOL_VERSION, ...(id !== undefined ? { id } : {}), ...message }));
  }

  private driver(agent: string): Driver {
    return this.agents.driver(agent);
  }

  private plugins(agent: string): PluginManager {
    const driver = this.driver(agent);
    if (!driver.plugins) throw new Error(`${driver.info().displayName} has no plugins to manage`);
    return driver.plugins;
  }

  private mcp(agent: string): McpManager {
    const driver = this.driver(agent);
    if (!driver.mcp) throw new Error(`${driver.info().displayName} has no MCP servers to manage`);
    return driver.mcp;
  }

  private permissionRules(agent: string): PermissionRuleManager {
    const driver = this.driver(agent);
    if (!driver.permissionRules) throw new Error(`${driver.info().displayName} keeps no permission rules`);
    return driver.permissionRules;
  }

  private accounts(agent: string): AccountManager {
    const driver = this.driver(agent);
    if (!driver.accounts) throw new Error(`${driver.info().displayName} has no accounts to connect here`);
    return driver.accounts;
  }

  private session(sessionId: string): DriverSession {
    const slot = this.sessions.get(sessionId);
    if (!slot?.session || slot.closed) throw new Error(`no running session ${sessionId}`);
    return slot.session;
  }
}

function ack(): HostMessage {
  return { kind: 'ack' };
}

function cancelled(): { outcome: 'cancelled'; reason: string } {
  return { outcome: 'cancelled', reason: 'The agent host is shutting down' };
}

/** A request's own cancellation reply, for a session that ended first. */
function cancelledReply(message: SessionRequest): Reply {
  switch (message.kind) {
    case 'request-permission':
      return { kind: 'permission-outcome', payload: { outcome: 'cancelled', reason: SESSION_ENDED_REASON } };
    case 'ask-question':
      return { kind: 'question-outcome', payload: { outcome: 'cancelled', reason: SESSION_ENDED_REASON } };
    case 'request-plan-approval':
      return { kind: 'plan-outcome', payload: { outcome: 'cancelled', reason: SESSION_ENDED_REASON } };
  }
}

/** Wait for `promise`, but no longer than `ms`. */
async function bounded(promise: Promise<unknown> | undefined, ms: number): Promise<void> {
  if (!promise) return;
  let timer: NodeJS.Timeout | undefined;
  await Promise.race([
    promise.catch(() => {}),
    new Promise<void>((resolve) => {
      timer = setTimeout(resolve, ms);
      timer.unref?.();
    }),
  ]);
  if (timer) clearTimeout(timer);
}

function selectOutcome(reply: Reply | null, kind: 'permission-outcome'): SelectOutcome {
  return reply?.kind === kind ? reply.payload : cancelled();
}

function isReply(message: BridgeMessage): message is Reply {
  return (
    message.kind === 'permission-outcome' ||
    message.kind === 'plan-outcome' ||
    message.kind === 'question-outcome'
  );
}
