# CLAUDE.md

Guidance for Claude Code (claude.ai/code) when working in this repository.

## Project identity

CodeDeck+ is a community-maintained continuation of CodeDeck Next: run coding
agents (Claude Code, OpenCode, DeepSeek Harness, Qwen Code, Pi) on a laptop/VPS ("the bridge") and drive them
from an Android phone over end-to-end-encrypted Nostr. It started as a merge of
the two upstream projects (`codedeck-next-bridge`, `codedeck-next-mobile`) and
has since been rebuilt: the protocol, the bridge and the phone's core are Rust;
the TypeScript left runs the agent SDKs (`packages/agent-host`) and launches
the bridge from VS Code (`packages/vscode-extension`). It adds infrastructure
the upstream did not design for:

- a Nostr relay that requires **NIP-42 `AUTH`** (e.g. a self-hosted Haven relay),
- a bridge that only reaches its relays over **Tor** (SOCKS5),
- the phone routing through **Orbot** instead (Android's Tor app).

### Non-negotiable structure

- **No upstream tracking.** The protocol and both halves have been rewritten,
  so upstream changes are not pulled in mechanically; an idea worth taking from
  upstream is re-implemented here as an ordinary change.
- The **editable** code is `crates/*`, `packages/agent-host`,
  `packages/vscode-extension` and `apps/android`.
  The former Tauri app (`apps/mobile`, protocol v10) is no longer on
  master; the tag `archive/tauri-app` points at the last commit that has it, as the
  base of a future desktop client. Comments that name a file under
  `apps/mobile/` ("Port of …") mean that file at the tag.
- **`crates/protocol` is the single source of truth for the phone wire**, and
  **`crates/agent-protocol` for the driver protocol** (bridge ⇄ agent host).
  Decoders are **total** (they return a result, never panic or throw).
  Protocol v12 is a **clean break** — no compatibility with earlier peers, no
  version-ladder logic; gate new features on capability strings or on the
  agent catalog's `supports` flags. `crates/protocol` depends on nothing else in
  the workspace, so any client can treat it as the spec.
- **Nothing outside a driver knows a particular agent.** Agent-specific
  behaviour (SDK translation, modes, permission policy, credential and provider
  mapping) lives in `packages/agent-host/src/drivers/<agent>/`; the bridge and
  the phone work from the catalog the host reports. See `docs/PROTOCOL.md`,
  "Adding an agent".
- **Scope is a remote for coding agents, nothing else.** Removed on purpose,
  never reintroduce: NIP-17 DMs, Marmot/MLS chat, device-test sessions,
  bridge output coalescing, GSD. OpenCode is the default agent.
- **Every phone event is signed by the identity key** (commands, grants,
  NIP-42 AUTH, Blossom auth). Session keys only key NIP-44 payloads; they
  never sign. The one other signer is a browser on the web page: its
  commands are signed by a key of its own, which an identity-signed
  `web-sign-in` let in, and it may send only what
  `bridge_core::browser_may_send` names (`docs/WEB-CLIENT.md`).
- **No migrations.** A breaking change to persisted or wire data is reshaped
  directly, old data skipped tolerantly on load, and the PR says so.

## Commands

**Two supported ways to get a toolchain, pick by host OS — never assume
`pnpm`/`node`/`cargo`/`java` are already on `PATH` without checking which
applies. `./codedeck doctor` answers what this machine has right now.** Every
command below runs on both engines: Docker when its daemon answers, otherwise
the vendored toolchain — the caller does not have to choose.
`CODEDECK_ENGINE=local` prefers the vendored toolchain even with Docker up,
for whatever this host has one for.

- **Windows (the maintainer's usual host):** no toolchain on the host at
  all; the `./codedeck` script (Git Bash) finds one. By default that is
  Docker: the commands that hold a container open (`dev`, `android`, `live`)
  keep ONE long-lived container and sync the tree into it, so nothing
  re-tars the repo per command, and a git worktree gets a `dev`/`live`
  container of its own (`codedeck-dev-<worktree>`, caches shared).
  With `CODEDECK_ENGINE=local` everything but the APK build runs in this
  tree instead, on a toolchain vendored into `./toolchain/` (Node, Rust's
  GNU toolchain with a GCC beside it, a JDK and the Android SDK; nothing
  system-wide): `check`, `e2e`, `dev`, `live`, `regen` and `android`, with
  no container and no sync. The agent host and the app's checks then run
  as CI runs them. The crates do not: CI builds them with MSVC on Windows,
  and its bar is the Linux job, which also compiles the `cfg(unix)` code a
  Windows build never sees — so CI stays the judge, and
  `CODEDECK_ENGINE=docker ./codedeck check` is that Linux run on this
  machine.
- **Linux (e.g. inside a container that doesn't itself have Docker-in-Docker,
  or any bare Linux machine):** `scripts/install-toolchain.sh` installs the
  toolchain into `./toolchain/` (gitignored), independent of anything already
  on that machine: a JDK, Rust (+ the Android targets), Node.js with the exact
  pinned pnpm, the Android SDK/NDK, and a Zig host-`cc` shim (active only when
  the machine has no C compiler). It takes the components a command needs —
  `node`, `rust`, `android` or `java` — so a host that works on one part of
  the repo never downloads the rest (the SDK and NDK alone are a few GB); no
  argument installs everything. `source toolchain/env.sh` puts whatever is
  installed on `PATH`. A docker binary that is present but whose daemon is
  down is an error to fix, not a trigger for the local path.

The toolchain belongs to the repository, not to a checkout: a git worktree
uses the main checkout's `./toolchain/` and, on the local engine, builds
into its cargo target directory (dependencies shared, each checkout's own
crates kept apart).

```bash
# What exists right now — Docker, images, volumes, containers, the agent
# cache, the Android SDK. Start here when something looks wrong.
./codedeck doctor

# Workspace verification, in throwaway containers (nothing installed locally
# is required). A change is not done until `check` is green — plus, for a
# change the app sees, `./codedeck android test verifyPaparazziDebug lintDebug`
# (`check --changed` runs both, by what differs from master).
# Every step runs and the last lines list each one; without a terminal a step
# prints one line (and the tail of its log if it failed), the rest is in
# dist/logs/ — so the output is read whole, never redirected and tailed.
./codedeck check         # agent host typecheck + test + build; cargo clippy,
                         # test and doc (-D warnings) for every crate
./codedeck check --changed  # only the parts that differ from master — and the
                         # app's bar too, when its inputs do
./codedeck typecheck     # typecheck / clippy only
./codedeck test          # tests only
./codedeck e2e           # the ignored tests that drive a built agent host
                         # from Rust: driver protocol, bridge end to end,
                         # a browser on the web page
./codedeck ci [PR]       # the pull request's checks, and the end of the log
                         # of each failed one (--watch waits for them)

# A generated file: regenerated where the toolchain is, written back here.
./codedeck regen cargo-lock   # after any Cargo.toml change (CI runs --locked)
./codedeck regen ts           # the host's types, after a driver-protocol change
./codedeck regen pins         # pnpm-lock.yaml + install pins, after a package.json change
./codedeck regen bindings     # the UniFFI Kotlin bindings, after an FFI change

# The loop between checks: one long-lived container, tree synced in, caches warm.
./codedeck dev <cmd…>    # run <cmd> in it, at the repo root (bare: a shell)
                         # without a terminal it stops after 30 min (--timeout S, 0 = never)
./codedeck dev vitest …  # the agent host's test files, run once
./codedeck android test  # the app's unit tests, then the counts and failures
./codedeck android lint  # lintDebug, then what the report says
./codedeck live opencode # one real agent session, everything the host reports
./codedeck live claude-code --fake-model --prompt /tool
                         # the same session against a local model server:
                         # no account, no network, fixed replies (see below)

# The deployed bridge service (Docker Compose)
./codedeck bridge up     # build if needed and start
./codedeck bridge logs   # follow logs
./codedeck bridge pair   # open a pairing window on the running bridge (QR + URL)
./codedeck bridge down

# The Android app — Windows: Docker (its own toolchain image, several GB
# first run); Linux: scripts/install-toolchain.sh once, then the -local script.
./codedeck apk                               # debug APK into dist/ (Docker)
./codedeck apk --target aarch64-linux-android # ...for an arm64 device only:
                                             # dist/codedeck-plus-<rev>-debug-arm64-v8a.apk
apps/android/scripts/build-apk-local.sh      # debug APK, Linux/local path
```

Narrower loops run in the dev container, which keeps its node_modules and the
caches between commands: `./codedeck dev cargo test -p <crate>`,
`./codedeck dev vitest run <file>` (the agent host's own tests). Tests marked
`#[ignore]` need Node and a built agent host; `./codedeck e2e` builds the
bundle and runs the two CI runs (the driver-protocol spawn test, and the
bridge end-to-end tests: a phone, and a browser on the web page). Before a release, the acceptance test runs the real
phone core against a throwaway bridge with the real OpenCode (MCP changes
across restarts, a free model's session resumed across a restart):
`./codedeck dev sh -c 'CODEDECK_AGENT_CACHE=/agents cargo test -p bridge-runtime --test acceptance -- --ignored --test-threads 1'`.

Edits made inside the dev container are discarded by the next sync, which is
why a generated file goes through `./codedeck regen` (it copies the result
back) and is never edited or regenerated by hand in there. Every
dev container shares one cargo target volume and cargo judges freshness by
mtime, so while another checkout builds, an error naming the other
branch's types means stale artifacts — touch the crate and rebuild. Never
pass `--offline` to the Android build (AGP downloads its platform).

A build takes every core it is shown. On a machine that is also being used,
`CODEDECK_CPUS=<cores>` and `CODEDECK_MEMORY=<4g>` bound every container the
script runs (a cpuset, so cargo, vitest and Gradle size themselves to it);
on the local engine `CODEDECK_CPUS` becomes the jobs and workers those
tools start, and there is no memory bound. Set them in the environment the
agent runs with, not in the repository.

### Asking an agent a question — three tiers, cheapest first

A run costs what its model costs, so pick the tier by what needs proving.
Tiers one and two spend nothing; tier three is where a subscription or a
balance is at stake, so pass `--model` and never borrow the bridge's
credentials (`--env` is for the agent's own paths, not its keys).

1. **`live fake`** — the scripted test agent: the driver protocol's own
   plumbing, with no SDK and no model at all.
2. **`live <agent> --fake-model`** — a real agent (claude-code, opencode,
   deepseek-harness, qwen-code, pi) against a local model server
   (`packages/agent-host/tools/fake-model.mjs`). The session is real, the
   model is not: each prompt is a scenario — `/tool` (a tool call; OpenCode
   and Pi ask permission for it), `/question` (a question form), `/plan-approval`
   (a plan card), `/task <brief>` (a Pi sub-agent running the brief),
   `/background` (a background shell), `/error` (an API failure), `/long` (a
   long answer and a large context) — and anything else is echoed. Nothing reaches an account,
   and CI runs the same thing for claude-code and pi
   (`src/drivers/claude/__tests__/claudeFakeModel.test.ts`,
   `src/drivers/pi/__tests__/piFakeModel.test.ts`).
3. **A real model** — OpenCode on its free Zen models
   (`--model opencode/cat-jam-free`) for fidelity, since only a real model
   chooses its own tool arguments and writes prose. Everything else on
   claude-code, deepseek-harness, qwen-code or pi spends the account. The
   commands for each tier are in the verify-changes skill.

### Tests

What a test is for here: catching the regression an agent would otherwise
ship. So:

- **Behaviour through the public surface** (a command in, effects or wire
  frames out) — never a restated constant, a serde derive, a library round
  trip or a private counter.
- **A fake must match the real agent.** Every fake of an agent or server
  (OpenCode client, ACP agent, Claude SDK) states only behaviour checked
  against the real binary (`./codedeck live <agent> --fake-model`); one
  shared fake per agent, and a divergence found live becomes a test case.
- **Each absolute constraint has a test that fails when it is broken** (Tor
  routing, secrets out of logs and the wire, total decoders). A new test is
  proven by breaking the code it guards once and watching it fail.
- **Deterministic:** injected clocks or paused tokio time, waits on events;
  a sleep is a timeout guard, never the thing that orders a test.
- A bug fix starts with the test that reproduces it.

Narrowest run per area: `dev cargo test -p <crate> [name]`, `dev vitest run
<file> [-t name]`, `android test --tests <Class>`, and the corpora
(`crates/protocol/fixtures/corpus.json`, the display corpus) for wire and
transcript shape.

### Efficiency

Every event is signed, NIP-44 encrypted and often a Tor round trip, to a
phone on battery or a small VPS bridge — so cost is decided in the design:
deltas, not whole state (offsets + appended text); bursts coalesced on a
timer; nothing sent that nobody watches (only the session on screen);
ephemeral kinds for anything recoverable; the direct link when there is one.
A PR that changes traffic states its cost.

### Bumping an agent

One commit per package. Bump `packages/agent-host/package.json`, install,
then `pnpm --filter @codedeck/agent-host run gen:platform-packages`
(regenerates the install pins; copy `pnpm-lock.yaml` and
`src/generated/*` back). The DeepSeek Harness subtree is re-resolved from
scratch (remove the dependency, install, add it back): an in-place update
keeps the previous release's lock entries and mixes two releases. Then
`./codedeck live <agent> --fake-model --prompt hello --prompt /tool
--prompt /question`, read the release notes for what the driver relies on,
account for new tools in the driver's tool table (its drift test), and
update the fake's "verified against" header only for what was re-checked.
`.github/workflows/agent-updates.yml` reports new releases in one issue,
weekly and again when a merge changes the pins (closing it when none trail).

### CI and releases

- `.github/workflows/ci.yml` runs on every push to `master` and every PR: the
  agent host's typecheck + test + build; cargo test + clippy for every crate;
  the driver-protocol drift check, host spawn test and bridge end-to-end test;
  the bridge crates, agent host tests and end-to-end test again on Windows;
  and the Android unit/screenshot tests with the UniFFI bindings drift check.
  A `changes` job path-filters every other job, so an untouched area costs no
  runner; only `master` runs save the Rust caches (a PR's cache is scoped to
  that PR and would only crowd the 10 GB quota).
- `.github/workflows/release.yml` runs on a `vMAJOR.MINOR.PATCH` tag: it builds
  and publishes one GitHub Release with the signed APK, the bridge for Linux
  x86_64 and aarch64, Windows x86_64 and macOS aarch64 (archives: binary + agent host +
  Node; the agents' own binaries are installed on demand, pinned to
  pnpm-lock.yaml's sha512),
  and the bridge container image (`ghcr.io/<owner>/codedeck-plus-bridge`). A
  tag with a hyphen (`v1.2.3-rc1`) is a prerelease. See the `cut-release`
  skill.

## Workflow

- **Branch + PR, never direct commits to `master`.** Start from an up-to-date
  `master`, create `<type>/<short-kebab-slug>` with the conventional type the
  work's commits would use — `fix/`, `feat/`, `ci/`, `build/`, `test/`,
  `perf/`, `docs/`, `chore/` — do all of a request's commits there (one branch
  per request, not per commit), then open a PR with `gh pr create` and a real
  summary. Leave the PR open for the user to merge
  unless they explicitly say to merge it. Small doc/config housekeeping the user
  is directing turn-by-turn may go straight to the working branch they name.
  The one exception to the PR: a minimal change with nothing to review or
  test — a doc line, a comment, a typo — may be committed straight to
  `master`, but only after asking the maintainer, every time.
- **One good PR per feature, not one per piece.** A feature and the parts it
  needs to be whole — its settings screens, its follow-ups found along the
  way, its docs — land in one PR, one commit per part (the Pi agent: driver,
  accounts, MCP, packages and approval tiers, eight commits, one PR). A
  series of small PRs for one thing costs review, CI runs and merge order for
  nothing; split only work that is truly independent.
- **Multi-part requests: one task at a time.** Implement, verify with
  `./codedeck check` (or the narrowest sufficient subset), commit that task, then
  start the next. Do not batch unrelated changes into one commit.
- A change is not finished until typecheck + tests pass. If you cannot run them
  (Docker unavailable), say so explicitly in the summary — do not imply they
  passed.
- **A branch's history is what it changes, not how it got there.** `fix:` is
  for a bug that reached `master`. A correction to a commit of the same
  branch — a review or bug-hunt finding, a red CI job, a typo — is folded
  into the commit that introduced it, so `master` never carries a commit
  that was already known to be wrong: `git commit --fixup <sha>`, then
  `git rebase --autosquash origin/master` and
  `git push --force-with-lease` (the branch is this request's own until it
  merges). The PR description says what review changed. History already on
  `master` is never rewritten: tags, releases and PR links point into it.

## Commit and comment safety

- **English only, everywhere it lands in the tree or history**: code, comments,
  commit subjects and bodies, PR titles and descriptions. The conversation with
  the maintainer may be in another language; the artifacts are not.
- **No literal `@word` in any commit message, PR body, or code comment.** GitHub
  auto-links `@word` as a user mention and notifies a real account — and the most
  common way this rule is missed is scoped package names and framework tokens
  that do not *feel* like a mention: `@codedeck/core`, `@codedeck/protocol`,
  `@tauri-apps/cli`, `@anthropic-ai/claude-agent-sdk`. Fix by wrapping the token
  in backticks (`` `@codedeck/core` ``), dropping the `@` ("the codedeck/core
  package"), or rephrasing. Scan every drafted commit message for `@` before
  `git commit`; "does this look like a person" is not a sufficient filter.
- **Comments and commit messages must stand on their own.** State the actual
  invariant, constraint, or behaviour being preserved — do not make a `CDX-0NN` /
  `CDB-0NN` ticket id or "see commit `<sha>`" the *only* explanation. Upstream's
  existing `CDX-` tags are fine as traceability breadcrumbs alongside a real
  explanation; a new comment that says only "CDX-071 gate" is not.
- Do not reference the current task, the PR, or "the fix" in code comments — the
  comment outlives all three.
- **Commits, PRs and comments say only what is true of the repository.** Nothing
  that matters only on the machine the work was done on: local cleanups
  (deleted build output, old APKs, scratch files), local paths, disk sizes, the
  state of a local checkout or toolchain. A reader of the history has none of
  it. How the change was verified (the checks run, a live run) stays.


## Architecture and layering

```
crates/protocol          the phone wire: messages, total codec, kinds, ranges,
    │                    chunking, capabilities, NIP-44/NIP-42 primitives.
    │                    Depends on nothing internal.
    ├── crates/agent-protocol    the driver protocol (bridge ⇄ agent host);
    │                            the host's TS types are generated from it.
    ├── crates/nostr-transport   relay WebSocket + SOCKS5 driver, NIP-42 AUTH.
    │
    ├── crates/bridge-core       the bridge engine: sessions, restarts, cards,
    │        │                   seqs, sync, pairing, ingest, credentials — a
    │        │                   pure state machine (inputs in, effects out).
    │        └── crates/bridge-runtime   the `codedeck-bridge` binary: relays,
    │                            agent host process, state/transcript files,
    │                            workspace, uploads, direct link, CLI.
    │                                 │ stdio (driver protocol)
    │                            packages/agent-host   Node: one driver per agent
    │                            (opencode, claude, deepseek, qwen, pi, fake) around
    │                            its SDK.
    │                            packages/vscode-extension   installs a release's
    │                            bridge (sha256 baked in at release), runs it on
    │                            the workspace, pairs through `pair --json`.
    │
    └── crates/client-core       the phone's pure core: stores, connection FSM,
             │                   sync/merge, presentation.
             └── crates/client-runtime   async host (tokio, transport, ports)
                      └── crates/client-ffi   UniFFI surface → apps/android
```

- **Pure cores stay pure.** `crates/client-core` and `crates/bridge-core` have
  no tokio, no sockets, no filesystem: they return effects (or read through
  small synchronous ports) and are tested deterministically with in-memory
  ports. I/O belongs in the runtimes.
- **The phone and the bridge share only `protocol` (and `nostr-transport`).**
  Neither core depends on the other.
- **Capability negotiation** — see the note at the top of
  `crates/protocol/src/capabilities.rs`. The only capabilities are `files`
  and `session-keys`, both gates. What an agent can do is catalog data
  (`supports`), not a capability. Do not add a new string unless a peer that
  has not seen it would otherwise hard-fail. The protocol version is not a
  capability: every message carries it as `v`.

## Absolute constraints (do not suggest workarounds)

- Never introduce pre-v12 protocol compatibility.
- Every phone-wire change starts in `crates/protocol` (with a corpus fixture);
  every driver-protocol change in `crates/agent-protocol` (then regenerate the
  host's types). Keep the decoders total.
- **When a Tor/SOCKS proxy is set, ALL Nostr traffic goes through it — on the
  bridge and on the phone alike.** Nostr traffic is anything to a relay or a
  Blossom server: relay connections, Blossom uploads and downloads. No path
  to one may bypass the proxy while it is set (loopback, which never leaves
  the machine, excepted). Other outbound calls (provider
  token checks, the agents' own API traffic) do not use it and are not a
  proxy bypass. A machine's direct link is not Nostr traffic either — it goes
  to the user's own bridge on a network they set up (LAN, VPN) and is dialled
  directly either way; only its `.onion` endpoints go through Orbot.
  Cleartext `ws://` / `http://` is allowed only to `.onion` hosts (and
  loopback, for tests).
- Secrets — API keys, GitHub PATs, custom-provider tokens, Android keystore
  material — are never logged, never echoed back over the wire, and are wiped
  from component state immediately after send. In Rust they travel as
  `agent_protocol::Secret`, whose `Debug` is redacted. Never read the
  bridge's runtime state or config (`data/`, `state.json`, `config.json`,
  `opencode.json(c)`, `.mcp.json`) or `/proc/*/environ`; live tests use
  throwaway homes and no credentials.
- Do not downgrade Node / TypeScript / Rust / NDK versions to work around a build
  failure; fix the root cause.
- The image (`docker/Dockerfile`) and the release archives lay the bridge out as
  `codedeck-bridge` with `agent-host/dist/main.js` beside it; the binary looks
  there by default — keep them consistent. Neither ships the agents' own
  binaries: the agent host installs them on demand at the version and sha512
  pnpm-lock.yaml pins (the image into the `/data` volume). A host without npm
  registry access uses `CODEDECK_NPM_REGISTRY`, a one-time online
  `codedeck-bridge agents install <agent>…`, or a copied `/data/agents` volume. Never add
  a global Claude Code, OpenCode or DeepSeek Harness install — the version must
  follow the lockfile.

## History note

Commit `c0d8676` merged the two upstream repos into this monorepo as a pure
`git mv`; everything since is this fork's own. `docs/PROTOCOL.md` is the contributor contract; `crates/protocol` and
`crates/agent-protocol` are authoritative where they disagree. `docs/BRIDGE.md`
and `docs/CLIENT.md` describe each half as it is today.
