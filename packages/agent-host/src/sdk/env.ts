/**
 * A child process environment built from the host's own: every variable that
 * has a value, with the unset ones left out.
 *
 * The base may name a variable with an `undefined` value (it is typed that
 * way, and a caller can pass one); a child environment cannot hold that —
 * only strings — so it must be dropped rather than coerced.
 */
export function inheritedEnv(baseEnv: Record<string, string | undefined>): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (value !== undefined) env[key] = value;
  }
  return env;
}
