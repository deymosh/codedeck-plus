/**
 * The `qwen --acp` process behind the driver: where its entry point comes
 * from, the environment it runs in, and the ACP connection to it.
 *
 * The sharing, respawn and idle close are the ACP runtime's (acp/runtime);
 * what is Qwen Code's own is here: its CLI, the `--acp` argument, `$QWEN_HOME`,
 * and the two switches that keep it from updating itself or phoning home.
 *
 * Qwen Code's state — its settings, its conversation transcripts — lives under
 * `$QWEN_HOME`, the one variable every environment shares: the conversation a
 * session resumes is on disk, not in the process. The driver writes the
 * provider settings there (settings.ts); this module only points the process
 * at the directory.
 */
import * as path from 'node:path';
import { AcpRuntime, type AcpProcessEvents, type AcpProcessSpec, type SpawnFn } from '../../acp/runtime';
import { agentCacheDir } from '../../install/agentInstall';
import { AgentCli, cliCommand } from '../../sdk/agentCli';
import { QWEN_LABEL, QWEN_PACKAGE } from './install';
import { START_TURN_METHOD, TURN_REFUSED } from './tasks';

export type { SpawnFn } from '../../acp/runtime';

/** `$QWEN_HOME`: the operator's override, else a `qwen` directory beside the
 *  installed agent binaries (the bridge passes its own home, so this follows
 *  it). Qwen Code reads its settings and writes its transcripts here.
 *  Absolute: Qwen Code starts inside it, so a relative path would resolve a
 *  second time, against the home itself. */
export function qwenHomeDir(env: NodeJS.ProcessEnv = process.env): string {
  return path.resolve(env.CODEDECK_QWEN_HOME?.trim() || path.join(path.dirname(agentCacheDir(env)), 'qwen'));
}

/** Qwen Code's settings file, directly inside `$QWEN_HOME`. */
export function qwenSettingsPath(home: string): string {
  return path.join(home, 'settings.json');
}

/** The environment every Qwen process runs with: telemetry and the usage
 *  statistics ping off, whatever the operator's own settings say. */
export const QWEN_OFF_ENV: Record<string, string> = {
  QWEN_TELEMETRY_ENABLED: 'false',
  QWEN_USAGE_STATISTICS_ENABLED: 'false',
};

export interface QwenRuntimeOptions {
  /** An operator-provided CLI entry point (a `qwen` they installed and want
   *  used, `CODEDECK_QWEN_PATH`); wins over the installed tree. */
  qwenPath?: string;
  /** `$QWEN_HOME` — Qwen Code's state root. */
  home: string;
  cacheDir: string;
  registry?: string;
  log: (message: string) => void;
  /** Installs the runtime tree (install.ts). */
  installQwen: (options: { cacheDir: string; registry?: string; log: (message: string) => void }) => Promise<string>;
  /** Spawn seam for tests. */
  spawnFn?: SpawnFn;
  /** How long a process outlives its last session (0 to close at once). */
  idleCloseMs?: number;
  /** The configuration's version (a ConfigVersion shared by the MCP servers
   *  and the extensions): a session asking after a change gets a process
   *  started since, which has loaded it. */
  configVersion?: () => number;
}

export class QwenRuntime extends AcpRuntime<undefined, AcpProcessEvents> {
  private readonly cli: AgentCli;

  constructor(private readonly qwen: QwenRuntimeOptions) {
    super({
      log: qwen.log,
      tag: 'qwen',
      label: QWEN_LABEL,
      spawnFn: qwen.spawnFn,
      idleCloseMs: qwen.idleCloseMs,
      configVersion: qwen.configVersion,
    });
    this.cli = new AgentCli({
      ...(qwen.qwenPath !== undefined ? { path: qwen.qwenPath } : {}),
      pathEnv: 'CODEDECK_QWEN_PATH',
      cacheDir: qwen.cacheDir,
      ...(qwen.registry !== undefined ? { registry: qwen.registry } : {}),
      log: qwen.log,
      install: qwen.installQwen,
      packageName: QWEN_PACKAGE,
      tag: 'qwen',
      label: QWEN_LABEL,
    });
  }

  /** The CLI entry point: the operator's own, else the installed tree. */
  override entryPoint(): Promise<string> {
    return this.cli.entryPoint();
  }

  /** A background task of a session that has ended may still finish while
   *  the process serves others: the turn Qwen Code would start to tell the
   *  model is refused, so no request is spent on a conversation nobody has
   *  open. Qwen Code keeps the result queued in the process, for that
   *  conversation's next message. */
  protected override unclaimedExtRequest(method: string): Promise<unknown> | undefined {
    return method === START_TURN_METHOD ? Promise.resolve(TURN_REFUSED) : undefined;
  }

  /** One process's command and environment. */
  protected override spec(entry: string, env: Record<string, string>): AcpProcessSpec<undefined> {
    const command = cliCommand(entry, ['--acp']);
    // Qwen Code's state root is the driver's to set, never the session's: a
    // session that moved it would lose the conversation it is resuming.
    return {
      command: command.command,
      args: command.args,
      env: { ...env, ...QWEN_OFF_ENV, QWEN_HOME: this.qwen.home },
      // Qwen Code loads settings and `.env` files from the directory it
      // starts in before any session names its own; its home, as its CLI
      // commands run (plugins.ts), is the one place that is the user's.
      cwd: this.qwen.home,
      handle: undefined,
      detail: 'acp',
    };
  }

  /** Resolve (install) the runtime now, so a later session does not wait. */
  prepare(): Promise<void> {
    return this.cli.prepare();
  }

  /** Qwen Code's own version, from its package's manifest. `initialize`
   *  reports the real release as `agentInfo.version` (the session reads that
   *  directly); this is for a reader that has no process. */
  version(): Promise<string | undefined> {
    return this.cli.version();
  }

  /** Close every process, and forget the resolved entry point. Called on host
   *  shutdown. */
  override async close(): Promise<void> {
    await super.close();
    this.cli.forget();
  }
}
