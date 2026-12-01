/**
 * A scripted agent for tests — no SDK, no network, deterministic. Enabled
 * with `CODEDECK_AGENT_HOST_DRIVERS=fake`. Each prompt is a command:
 *
 *   permission <title>   ask to allow a tool call, then report the choice
 *   question             ask one multiple-choice question, report the answer
 *   plan                 propose a plan and ask for approval; an approving
 *                        option switches the session to that mode
 *   history              list the prompts this conversation received before
 *   crash                end with an error
 *   exit                 end normally
 *   anything else        echoed back
 *
 * Starting with `resume: "lost"` ends at once with `resumeLost`, like an
 * agent whose conversation is gone. A `fork` copies the prompts its source
 * conversation received before the named one (this host process remembers
 * them), and ends with an error when that prompt is not there; a revert
 * drops the named prompt and those after it, so `history` stops listing
 * them.
 */
import type { Driver, DriverSession, McpManager, McpState, PluginManager, PluginState, SessionContext, SessionMcpState } from '../../sdk/driver';
import { findForkPrompt, forkPointMissing, revertPointMissing } from '../../sdk/fork';
import { serverInfo } from '../../sdk/mcp';
import { now, PERMISSION_ALLOW, PERMISSION_DENY } from '../../sdk/tools';
import type {
  AgentInfo,
  InstalledPlugin,
  McpAction,
  McpServerAdd,
  McpServerInfo,
  OutputEntry,
  Persona,
  PluginAction,
  RevertPoint,
  SessionOption,
  SlashCommand,
  StartSession,
  UsageData,
} from '../../sdk/types';

export const FAKE_AGENT_ID = 'fake';

/** Each conversation's prompts, by its id, for `fork`. */
const conversations = new Map<string, string[]>();

const MODES = [
  { id: 'default', label: 'Ask' },
  { id: 'plan', label: 'Plan' },
  { id: 'auto', label: 'Auto' },
];

class FakeSession implements DriverSession {
  private turn = 0;
  private ended = false;
  private mode: string;
  private readonly prompts: string[];

  /** Servers switched off in this session. */
  private readonly mcpOff = new Set<string>();

  constructor(
    private readonly ctx: SessionContext,
    params: StartSession,
    private readonly mcp: FakeMcp,
  ) {
    this.mode = params.mode ?? 'default';
    if (params.resume === 'lost') {
      this.prompts = [];
      queueMicrotask(() => this.finish('the conversation to resume is gone', true));
      return;
    }
    let conversation = params.resume ?? `fake-${ctx.sessionId}`;
    if (params.fork) {
      const source = conversations.get(params.fork.from) ?? [];
      const at = findForkPrompt(source, (p) => p, params.fork);
      if (at < 0) {
        this.prompts = [];
        const why = forkPointMissing(params.fork);
        queueMicrotask(() => this.finish(why));
        return;
      }
      conversation = `fake-fork-${ctx.sessionId}`;
      conversations.set(conversation, source.slice(0, at));
    }
    this.prompts = conversations.get(conversation) ?? [];
    conversations.set(conversation, this.prompts);
    ctx.emit({
      type: 'info',
      nativeSessionId: conversation,
      model: params.model ?? 'fake-model',
      mode: this.mode,
    });
    ctx.emit({ type: 'ready' });
  }

  prompt(text: string): void {
    if (this.ended) return;
    this.prompts.push(text);
    void this.run(text.trim()).catch((err) => this.finish(String(err)));
  }

  private async run(text: string): Promise<void> {
    const turn = ++this.turn;
    this.ctx.emit({ type: 'turn', state: 'running' });
    const [command, ...rest] = text.split(' ');
    const arg = rest.join(' ');
    switch (command) {
      case 'permission': {
        const outcome = await this.ctx.requestPermission({
          requestId: `perm-${turn}`,
          toolName: 'Bash',
          kind: 'execute',
          title: arg || 'echo hi',
          locations: [],
          options: [PERMISSION_ALLOW, PERMISSION_DENY],
        });
        this.say(outcome.outcome === 'selected' ? `permission: ${outcome.optionId}` : `permission cancelled: ${outcome.reason}`);
        break;
      }
      case 'question': {
        const outcome = await this.ctx.askQuestion(`question-${turn}`, [
          { header: 'Color', question: 'Which color?', options: [{ label: 'Red' }, { label: 'Blue' }] },
        ]);
        this.say(outcome.outcome === 'answered' ? `answer: ${outcome.answers.map((a) => (a.type === 'selected' ? a.labels.join(', ') : a.text)).join(' | ')}` : `question cancelled: ${outcome.reason}`);
        break;
      }
      case 'plan': {
        this.entries([{ timestamp: now(), entryType: 'plan', text: '1. Do the thing\n2. Check it' }]);
        const outcome = await this.ctx.requestPlanApproval(`plan-${turn}`, [
          { id: 'auto', label: 'Approve' },
          { id: 'revise', label: 'Keep planning' },
        ]);
        if (outcome.outcome === 'selected' && outcome.optionId !== 'revise') {
          this.mode = outcome.optionId;
          this.ctx.emit({ type: 'info', mode: this.mode });
        }
        this.say(outcome.outcome === 'selected' ? `plan: ${outcome.optionId}` : `plan cancelled: ${outcome.reason}`);
        break;
      }
      case 'crash':
        this.finish('fake crash');
        return;
      case 'exit':
        this.finish();
        return;
      case 'history':
        // What this conversation holds, so a test can see what a fork kept.
        this.say(`history: ${this.prompts.slice(0, -1).join(' | ')}`);
        break;
      default:
        this.say(`echo: ${text}`);
    }
    if (this.ended) return;
    this.entries([{ timestamp: now(), entryType: 'turn_complete' }]);
    this.ctx.emit({ type: 'turn', state: 'idle' });
  }

  private say(text: string): void {
    this.entries([{ timestamp: now(), entryType: 'text', role: 'agent', text }]);
  }

  private entries(entries: OutputEntry[]): void {
    if (!this.ended) this.ctx.emit({ type: 'entries', entries });
  }

  private finish(error?: string, resumeLost = false): void {
    if (this.ended) return;
    this.ended = true;
    this.ctx.emit({ type: 'ended', ...(error ? { error } : {}), ...(resumeLost ? { resumeLost } : {}) });
  }

  async interrupt(): Promise<void> {}

  /** Drops the prompt and every one after it; the fake changes no files. */
  async revert(point: RevertPoint): Promise<string[]> {
    const at = findForkPrompt(this.prompts, (p) => p, point);
    if (at < 0) throw new Error(revertPointMissing(point));
    this.prompts.length = at;
    return [];
  }

  async setOption(option: SessionOption, value: string): Promise<void> {
    if (value === 'invalid') throw new Error(`the fake agent refuses ${option} '${value}'`);
    if (option === 'mode') this.mode = value;
  }

  async getUsage(): Promise<UsageData | null> {
    return { available: true, windows: [{ label: '5h', utilization: 10, resetsAt: null }], fetchedAt: now() };
  }

  async listCommands(): Promise<SlashCommand[]> {
    return [
      { name: 'permission', description: 'Ask to allow a tool call', argumentHint: '<title>' },
      { name: 'question', description: 'Ask one multiple-choice question' },
      { name: 'plan', description: 'Propose a plan and ask for approval' },
    ];
  }

  /** The personas this session can run as. `global` is not among them: it is
   *  one only the whole machine lists. */
  async listPersonas(): Promise<Persona[]> {
    return [
      { id: 'build', label: 'Build' },
      { id: 'review', label: 'Review' },
    ];
  }

  async mcpStatus(): Promise<SessionMcpState> {
    return {
      servers: this.mcp.servers
        .filter((s) => s.enabled)
        .map((s) => ({ name: s.name, status: this.mcpOff.has(s.name) ? 'disabled' : 'connected', ...(this.mcpOff.has(s.name) ? {} : { tools: 1 }) })),
      toggles: true,
      projectWide: false,
    };
  }

  async toggleMcp(name: string, enabled: boolean): Promise<SessionMcpState> {
    if (!this.mcp.servers.some((s) => s.name === name)) throw new Error(`no MCP server '${name}'`);
    if (enabled) this.mcpOff.delete(name);
    else this.mcpOff.add(name);
    return this.mcpStatus();
  }

  async end(): Promise<void> {
    this.ended = true;
  }
}

/** One marketplace offering `echo`; installing, toggling and removing it
 *  change nothing outside this object. `nope` is never found. */
class FakePlugins implements PluginManager {
  private installed: InstalledPlugin[] = [];

  async list(available: boolean): Promise<PluginState> {
    const offered = this.installed.length === 0 ? [{ id: 'echo@fake', name: 'echo', marketplace: 'fake' }] : [];
    return { ...this.state(), ...(available ? { available: offered } : {}) };
  }

  async act(action: PluginAction, target: string): Promise<PluginState> {
    if (target !== 'echo@fake') throw new Error(`Plugin "${target}" not found in marketplace "fake"`);
    if (action === 'install') this.installed = [{ id: target, name: 'echo', marketplace: 'fake', enabled: true }];
    else if (action === 'uninstall') this.installed = [];
    else if (action === 'enable' || action === 'disable') this.installed = this.installed.map((p) => ({ ...p, enabled: action === 'enable' }));
    return this.state();
  }

  private state(): PluginState {
    return { installed: this.installed, marketplaces: [{ name: 'fake', source: 'fake/plugins' }], toggles: true };
  }
}

/** An in-memory MCP library: what was added, never a secret's value. */
class FakeMcp implements McpManager {
  servers: McpServerInfo[] = [];

  async list(): Promise<McpState> {
    return { servers: this.servers, toggles: true };
  }

  async act(action: McpAction, servers: McpServerAdd[], names: string[]): Promise<McpState> {
    if (action === 'add') {
      const added = servers.map((s) =>
        serverInfo({
          name: s.name,
          transport: s.setup.type,
          ...(s.setup.type === 'stdio' ? { command: s.setup.command, envKeys: Object.keys(s.setup.env ?? {}) } : { url: s.setup.url, headerKeys: Object.keys(s.setup.headers ?? {}) }),
          enabled: true,
        }),
      );
      this.servers = [...this.servers.filter((s) => !added.some((a) => a.name === s.name)), ...added];
    } else {
      const missing = names.find((n) => !this.servers.some((s) => s.name === n));
      if (missing) throw new Error(`no MCP server '${missing}'`);
      this.servers =
        action === 'remove'
          ? this.servers.filter((s) => !names.includes(s.name))
          : this.servers.map((s) => (names.includes(s.name) ? { ...s, enabled: action === 'enable' } : s));
    }
    return this.list();
  }
}

export class FakeDriver implements Driver {
  readonly plugins = new FakePlugins();
  readonly mcp = new FakeMcp();

  info(): AgentInfo {
    return {
      id: FAKE_AGENT_ID,
      displayName: 'Fake agent',
      modes: MODES,
      efforts: [
        { id: 'low', label: 'Low' },
        { id: 'high', label: 'High' },
      ],
      defaultMode: 'default',
      defaultPersona: 'build',
      supports: { models: true, usage: true, providers: false, interrupt: true, steer: true, fork: true, revert: true, commands: true, plugins: true, mcp: true, tasks: false, personas: true },
      credentials: [{ id: 'fake_token', label: 'Fake token', envVar: 'FAKE_AGENT_TOKEN' }],
    };
  }

  startSession(params: StartSession, ctx: SessionContext): DriverSession {
    if (params.cwd === '') throw new Error('the fake agent needs a working directory');
    return new FakeSession(ctx, params, this.mcp);
  }

  async listModels() {
    return {
      models: [{ id: 'fake-model', label: 'Fake model' }, { id: 'fake-large' }],
      defaultModel: 'fake-model',
    };
  }

  /** The machine-wide personas: the session's two plus one global agent that
   *  only the whole machine lists. */
  async listPersonas(): Promise<Persona[]> {
    return [
      { id: 'build', label: 'Build' },
      { id: 'review', label: 'Review' },
      { id: 'global', label: 'Global' },
    ];
  }

  async checkCredential(_credential: string, value: string): Promise<boolean | undefined> {
    if (value === 'valid') return true;
    if (value === 'invalid') return false;
    return undefined;
  }
}
