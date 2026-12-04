/**
 * The agents' settings from the bridge's config file: the bridge hands the
 * `agents` object down unread, and each setting reaches its driver as the
 * environment variable the module names — unless the environment already
 * sets that variable, which wins. Anything unusable is logged, never applied.
 */
import { describe, expect, it } from 'vitest';
import { qwenModule } from '../../drivers/qwen/module';
import type { DriverEnv } from '../../sdk/module';
import { driverEnv } from '../serve';
import { AGENT_SETTINGS_VAR } from '../settings';

function load(settings: unknown, env: NodeJS.ProcessEnv = {}) {
  const lines: string[] = [];
  const raw = typeof settings === 'string' ? settings : JSON.stringify(settings);
  const base = driverEnv({ ...env, [AGENT_SETTINGS_VAR]: raw, CODEDECK_AGENT_CACHE: '/nonexistent/agents' }, (l) => lines.push(l));
  return { env: base.env, base, lines };
}

describe("the agents' settings from the config file", () => {
  it('reach each driver as the variable its module names', () => {
    const { env, base, lines } = load({
      'qwen-code': { path: '/opt/qwen/cli.js' },
      opencode: { serverUrl: 'http://127.0.0.1:4096', port: 4096 },
    });
    expect(env.CODEDECK_QWEN_PATH).toBe('/opt/qwen/cli.js');
    expect(env.CODEDECK_OPENCODE_SERVER_URL).toBe('http://127.0.0.1:4096');
    expect(env.CODEDECK_OPENCODE_PORT).toBe('4096');
    expect(env[AGENT_SETTINGS_VAR]).toBeUndefined();
    expect(lines).toEqual([]);
    // The driver reads the variable: Qwen Code now runs the CLI it names.
    const ctx: DriverEnv = { ...base, ownEnv: base.env };
    expect(qwenModule.runtime!.find(ctx)).toBe('the CLI at /opt/qwen/cli.js');
  });

  it('lose to the same variable set in the environment', () => {
    const { env } = load({ 'qwen-code': { path: '/from/file' } }, { CODEDECK_QWEN_PATH: '/from/env' });
    expect(env.CODEDECK_QWEN_PATH).toBe('/from/env');
  });

  it('are logged and skipped when the host cannot use them', () => {
    const { env, lines } = load({
      'claude-cod': { path: '/typo' },
      'claude-code': { pth: '/typo', path: ['/not', '/a/string'] },
      opencode: { port: true },
      pi: 'not an object',
    });
    expect(env.CODEDECK_CLAUDE_PATH).toBeUndefined();
    expect(env.CODEDECK_OPENCODE_PORT).toBeUndefined();
    expect(env.CODEDECK_PI_PATH).toBeUndefined();
    expect(lines).toHaveLength(5);
    expect(lines[0]).toContain('"agents.claude-cod" names no agent');
    expect(lines[1]).toContain('"agents.claude-code.pth" is not a setting of Claude Code (it takes path)');
    expect(lines[2]).toContain('"agents.claude-code.path" must be a string or a number');
    expect(lines[3]).toContain('"agents.opencode.port" must be a string or a number');
    expect(lines[4]).toContain('"agents.pi" is not an object');

    const broken = load('{"opencode": ');
    expect(broken.lines).toEqual([expect.stringContaining('not JSON')]);
  });
});
