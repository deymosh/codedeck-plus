/**
 * An agent's CLI as a driver finds and runs it, for the agents that ship as
 * an npm package tree run with this host's node (DeepSeek Harness, Qwen Code,
 * Pi): the operator's own entry point when one is named, else the pinned tree
 * the driver installs the first time it needs it.
 */
import * as path from 'node:path';
import { isFile } from './executable';
import { packageVersionOf } from './version';

/**
 * How to run an agent's CLI: an entry point that is a script (`.js`,
 * `.mjs`, `.cjs`) runs with this host's own node, anything else — an
 * operator's own executable — as it stands. Never through a shell: the
 * arguments a session contributes are never shell syntax.
 */
export function cliCommand(entry: string, args: string[]): { command: string; args: string[] } {
  return /\.[cm]?js$/i.test(entry) ? { command: process.execPath, args: [entry, ...args] } : { command: entry, args };
}

export interface AgentCliOptions {
  /** An operator-provided CLI entry point (one they installed and want
   *  used); wins over the installed tree. */
  path?: string;
  /** The variable the operator names it with, for the error when it is not
   *  a file. */
  pathEnv: string;
  cacheDir: string;
  registry?: string;
  log: (message: string) => void;
  /** Installs the runtime tree and returns its CLI entry point. */
  install: (options: { cacheDir: string; registry?: string; log: (message: string) => void }) => Promise<string>;
  /** The npm package whose manifest says the agent's release. */
  packageName: string;
  /** The tag the driver's log lines carry. */
  tag: string;
  /** How the agent reads in a log line. */
  label: string;
}

export class AgentCli {
  private entry: Promise<string> | null = null;
  private knownVersion?: string;

  constructor(private readonly options: AgentCliOptions) {}

  /** The CLI entry point: the operator's own, else the installed tree. */
  entryPoint(): Promise<string> {
    if (this.options.path) {
      // The host's path: the agent starts in another directory (its home,
      // or the session's), where a relative one would name another file.
      const explicit = path.resolve(this.options.path);
      if (!isFile(explicit)) return Promise.reject(new Error(`${this.options.pathEnv} points at ${explicit}, which is not a file`));
      return Promise.resolve(explicit);
    }
    this.entry ??= this.options
      .install({
        cacheDir: this.options.cacheDir,
        ...(this.options.registry !== undefined ? { registry: this.options.registry } : {}),
        log: this.options.log,
      })
      .catch((error: unknown) => {
        // A download that failed is attempted again by the next session
        // rather than remembered as this driver's permanent state.
        this.entry = null;
        throw error;
      });
    return this.entry;
  }

  /**
   * Resolve the runtime now — installing it when the machine has none — so a
   * session that comes later does not wait for the download. A failure is
   * only logged: the next session asks again, and reports it then.
   */
  async prepare(): Promise<void> {
    try {
      await this.entryPoint();
    } catch (error) {
      this.options.log(`[${this.options.tag}] the ${this.options.label} runtime is not ready yet: ${error instanceof Error ? error.message : String(error)}`);
    }
  }

  /**
   * The agent's own version, from its package's manifest. An operator's own
   * CLI counts too: its entry is followed through symlinks to the package it
   * belongs to. Undefined when no such manifest is above it.
   */
  async version(): Promise<string | undefined> {
    if (this.knownVersion !== undefined) return this.knownVersion;
    try {
      // Only a found version is kept: one the tree cannot tell yet may be
      // readable once an install finishes.
      this.knownVersion = await packageVersionOf(await this.entryPoint(), this.options.packageName);
    } catch {
      // No runtime yet: the line goes without.
    }
    return this.knownVersion;
  }

  /** Forget the resolved entry point (host shutdown). */
  forget(): void {
    this.entry = null;
  }
}
