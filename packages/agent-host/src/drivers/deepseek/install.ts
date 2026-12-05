/**
 * Where the DeepSeek Harness runtime comes from when the machine has none:
 * `@deepseek-ai/dsh` and its whole dependency closure, installed on demand
 * (agentInstall.installPackageTree) at the version and sha512 pnpm-lock.yaml
 * pins (src/generated/dshPackages.ts). The release archives and the default
 * image ship no part of it — a driver that finds nothing on the machine
 * downloads the tree the first time it needs it.
 *
 * The harness is a pure-JS CLI: nothing runs until every package of that
 * closure sits in one `node_modules`, which is what the tree installer
 * reproduces. `lib/bin.js` is the CLI's entry point, run with the host's own
 * `node`.
 */
import { packageTreeCli } from '../../install/agentInstall';
import { DSH_PACKAGES } from '../../generated/dshPackages';

/** The npm package the harness ships as. */
export const DSH_PACKAGE = '@deepseek-ai/dsh';
/** How the driver refers to it in progress lines and errors. */
export const DSH_LABEL = 'DeepSeek Harness';

/** The harness's CLI in the pinned tree: `lib/bin.js` of the package. */
export const DSH_TREE = packageTreeCli(DSH_PACKAGE, DSH_PACKAGES, 'lib/bin.js', DSH_LABEL);
