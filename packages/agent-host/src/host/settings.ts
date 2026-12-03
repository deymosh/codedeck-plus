/**
 * Per-agent settings from the bridge's config file. The bridge knows no
 * agent: it hands `config.json`'s `agents` object down unread, as
 * CODEDECK_AGENT_SETTINGS (`{"<agent id>": {"<setting>": value}}`), and each
 * module names the settings it takes and the environment variable each one
 * stands for. A setting becomes that variable unless the environment already
 * sets it — the order every bridge setting follows (environment > file) —
 * so a driver reads one variable whichever way its owner chose.
 *
 * Anything the host cannot use is said in the bridge log and skipped: a
 * typo in the file must not pass for a setting that took effect.
 */
import type { DriverModule } from '../sdk/module';

export const AGENT_SETTINGS_VAR = 'CODEDECK_AGENT_SETTINGS';

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

/** `env` with each agent's settings from the file in their variables, and
 *  without the settings variable itself. */
export function withAgentSettings(
  env: NodeJS.ProcessEnv,
  modules: readonly DriverModule[],
  log: (message: string) => void,
): NodeJS.ProcessEnv {
  const raw = env[AGENT_SETTINGS_VAR];
  const out: NodeJS.ProcessEnv = { ...env };
  delete out[AGENT_SETTINGS_VAR];
  if (raw === undefined || raw.trim() === '') return out;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    log(`[agent-host] the agents' settings are not JSON — ignored`);
    return out;
  }
  if (!isObject(parsed)) {
    log(`[agent-host] "agents" in the config is not an object of agents — ignored`);
    return out;
  }
  for (const [id, given] of Object.entries(parsed)) {
    const module = modules.find((m) => m.id === id);
    if (!module) {
      log(`[agent-host] "agents.${id}" names no agent this host knows (${modules.map((m) => m.id).join(', ')}) — ignored`);
      continue;
    }
    if (!isObject(given)) {
      log(`[agent-host] "agents.${id}" is not an object of settings — ignored`);
      continue;
    }
    const known = module.settings ?? {};
    for (const [name, value] of Object.entries(given)) {
      const variable = Object.hasOwn(known, name) ? known[name] : undefined;
      if (variable === undefined) {
        const names = Object.keys(known);
        log(
          `[agent-host] "agents.${id}.${name}" is not a setting of ${module.label}` +
            `${names.length > 0 ? ` (it takes ${names.join(', ')})` : ' (it takes none)'} — ignored`,
        );
        continue;
      }
      if (typeof value !== 'string' && typeof value !== 'number') {
        log(`[agent-host] "agents.${id}.${name}" must be a string or a number — ignored`);
        continue;
      }
      if (out[variable]?.trim()) continue;
      out[variable] = String(value);
    }
  }
  return out;
}
