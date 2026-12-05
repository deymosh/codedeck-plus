/**
 * How a driver finds its agent's CLI (DeepSeek Harness, Qwen Code, Pi): the
 * operator's own entry point, else the pinned tree installed once, and the
 * version read from the package that entry belongs to.
 */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import * as path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { AgentCli, cliCommand, type AgentCliOptions } from '../agentCli';

const made: string[] = [];
afterEach(() => {
  vi.restoreAllMocks();
  for (const dir of made.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/** A package tree on disk: `<root>/node_modules/<name>/{package.json,cli.js}`. */
function packageTree(name: string, version: string): string {
  const root = mkdtempSync(path.join(tmpdir(), 'codedeck-agent-cli-'));
  made.push(root);
  const dir = path.join(root, 'node_modules', ...name.split('/'));
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ name, version }));
  writeFileSync(path.join(dir, 'cli.js'), '');
  return path.join(dir, 'cli.js');
}

type InstallArgs = Parameters<AgentCliOptions['install']>[0];

function cli(overrides: Partial<AgentCliOptions> = {}) {
  const logs: string[] = [];
  const installs: InstallArgs[] = [];
  const failures: Error[] = [];
  const entry = packageTree('@acme/agent', '1.2.3');
  const cacheDir = path.resolve('/cache');
  const agent = new AgentCli({
    pathEnv: 'CODEDECK_ACME_PATH',
    cacheDir,
    log: (line) => logs.push(line),
    install: async (options) => {
      installs.push(options);
      const failure = failures.shift();
      if (failure) throw failure;
      return entry;
    },
    packageName: '@acme/agent',
    tag: 'acme',
    label: 'Acme',
    ...overrides,
  });
  return {
    agent,
    logs,
    entry,
    cacheDir,
    installs: () => installs.length,
    installArgs: () => installs,
    failNextInstall: (error: Error) => failures.push(error),
  };
}

describe("an agent's CLI", () => {
  it("installs into the driver's cache, from its registry, logging to the driver", async () => {
    const c = cli({ registry: 'https://registry.test' });
    await c.agent.entryPoint();
    const [args] = c.installArgs();
    expect(args).toMatchObject({ cacheDir: c.cacheDir, registry: 'https://registry.test' });
    args!.log('progress');
    expect(c.logs).toEqual(['progress']);
    // No registry named: the installer's own default, not an empty one.
    const plain = cli();
    await plain.agent.entryPoint();
    expect(plain.installArgs()[0]).not.toHaveProperty('registry');
  });

  it('installs the tree once, however many sessions ask at the same time', async () => {
    const c = cli();
    const entries = await Promise.all([c.agent.entryPoint(), c.agent.entryPoint(), c.agent.entryPoint()]);
    expect(entries).toEqual([c.entry, c.entry, c.entry]);
    expect(await c.agent.entryPoint()).toBe(c.entry);
    expect(c.installs()).toBe(1);
  });

  it('tries a failed download again for the next session', async () => {
    const c = cli();
    c.failNextInstall(new Error('no network'));
    await expect(c.agent.entryPoint()).rejects.toThrow('no network');
    expect(await c.agent.entryPoint()).toBe(c.entry);
    expect(c.installs()).toBe(2);
  });

  it("prepares ahead of a session, logging a failure instead of throwing it", async () => {
    const c = cli();
    c.failNextInstall(new Error('no network'));
    await c.agent.prepare();
    expect(c.logs).toEqual(['[acme] the Acme runtime is not ready yet: no network']);
    await c.agent.prepare();
    expect(c.installs()).toBe(2);
  });

  it("runs the operator's own CLI, resolved from the host's directory, and installs nothing", async () => {
    const c = cli();
    // Relative to the host's directory, whichever drive the temp dir is on.
    vi.spyOn(process, 'cwd').mockReturnValue(path.dirname(path.dirname(c.entry)));
    const own = cli({ path: path.join('agent', 'cli.js') });
    expect(await own.agent.entryPoint()).toBe(c.entry);
    expect(own.installs()).toBe(0);
  });

  it("names the variable when the operator's CLI is not a file", async () => {
    const missing = path.resolve('/nowhere/agent.js');
    const c = cli({ path: missing });
    await expect(c.agent.entryPoint()).rejects.toThrow(`CODEDECK_ACME_PATH points at ${missing}, which is not a file`);
  });

  it('reads the version from the package the entry belongs to, and keeps only a found one', async () => {
    const c = cli();
    c.failNextInstall(new Error('no network'));
    expect(await c.agent.version()).toBeUndefined();
    expect(await c.agent.version()).toBe('1.2.3');
    expect(await cli({ packageName: '@acme/other' }).agent.version()).toBeUndefined();
  });

  it('installs again after it forgot the entry (host shutdown)', async () => {
    const c = cli();
    await c.agent.entryPoint();
    c.agent.forget();
    await c.agent.entryPoint();
    expect(c.installs()).toBe(2);
  });

  it('runs a script with this host node and anything else as it stands', () => {
    expect(cliCommand('/t/cli.mjs', ['--acp'])).toEqual({ command: process.execPath, args: ['/t/cli.mjs', '--acp'] });
    expect(cliCommand('/usr/bin/dsh', ['--profile', 'acp'])).toEqual({ command: '/usr/bin/dsh', args: ['--profile', 'acp'] });
  });
});
