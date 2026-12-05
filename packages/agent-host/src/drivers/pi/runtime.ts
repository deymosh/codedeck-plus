/**
 * Where the Pi CLI comes from, and the state root every Pi process shares.
 *
 * There is no process pool here: a Pi process serves exactly one conversation
 * (the RPC mode's `new_session` and `--session` switch are the same process,
 * but a CodeDeck session never leaves its own), so each driver session owns
 * one child and closes it with the session (rpc.ts).
 *
 * Pi's own state — provider credentials, settings, sessions — lives under
 * `$PI_CODING_AGENT_DIR`, the directory every process is pointed at. A
 * conversation resumed after a restart is on disk, not in the process.
 */
import * as path from 'node:path';
import { agentCacheDir } from '../../install/agentInstall';
import { AgentCli } from '../../sdk/agentCli';
import { PI_LABEL, PI_PACKAGE } from './install';

/** `$PI_CODING_AGENT_DIR` inside a CodeDeck-managed home: the directory Pi
 *  writes `settings.json`, `auth.json`, `models.json` and `sessions/` into. */
export const PI_AGENT_DIR_ENV = 'PI_CODING_AGENT_DIR';

/** `$CODEDECK_PI_HOME`: the operator's override, else a `pi` directory beside
 *  the installed agent binaries (the bridge passes its own home, so this
 *  follows it). Absolute: a process starts inside `cwd`, so a relative path
 *  would resolve a second time, against the session's working directory. */
export function piHomeDir(env: NodeJS.ProcessEnv = process.env): string {
  return path.resolve(env.CODEDECK_PI_HOME?.trim() || path.join(path.dirname(agentCacheDir(env)), 'pi'));
}

export interface PiRuntimeOptions {
  /** An operator-provided CLI (a `pi` they installed and want used,
   *  `CODEDECK_PI_PATH`); wins over the installed tree. */
  piPath?: string;
  cacheDir: string;
  registry?: string;
  log: (message: string) => void;
  /** Installs the runtime tree (install.ts). */
  installPi: (options: { cacheDir: string; registry?: string; log: (message: string) => void }) => Promise<string>;
}

export class PiRuntime {
  private readonly cli: AgentCli;

  constructor(pi: PiRuntimeOptions) {
    this.cli = new AgentCli({
      ...(pi.piPath !== undefined ? { path: pi.piPath } : {}),
      pathEnv: 'CODEDECK_PI_PATH',
      cacheDir: pi.cacheDir,
      ...(pi.registry !== undefined ? { registry: pi.registry } : {}),
      log: pi.log,
      install: pi.installPi,
      packageName: PI_PACKAGE,
      tag: 'pi',
      label: PI_LABEL,
    });
  }

  /** The CLI entry point: the operator's own, else the installed tree. */
  entryPoint(): Promise<string> {
    return this.cli.entryPoint();
  }

  /** Resolve (install) the runtime now, so a later session does not wait. */
  prepare(): Promise<void> {
    return this.cli.prepare();
  }

  /** Pi's own version, from its package's manifest. */
  version(): Promise<string | undefined> {
    return this.cli.version();
  }

  /** Forget the resolved entry point. Called on host shutdown. */
  async close(): Promise<void> {
    this.cli.forget();
  }
}
