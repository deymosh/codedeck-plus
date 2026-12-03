# CodeDeck protocol v12 — contributor contract

Two protocols meet in the bridge:

- **the phone wire** — phone ⇄ bridge over Nostr relays. Source of truth:
  `crates/protocol` (`commands.rs`, `events.rs`, `common.rs`). Both sides
  decode at ingest with total decoders (an invalid payload is logged and
  dropped, never thrown). `crates/protocol/fixtures/corpus.json` pins the JSON
  shape of every message.
- **the driver protocol** — bridge ⇄ agent host over a pipe. Source of truth:
  `crates/agent-protocol`; the agent host's TypeScript types are generated
  from it (`packages/agent-host/src/generated/`, CI fails on drift).

This document covers what the types alone cannot tell you: conventions,
invariants, and why.

Each version is a clean break from the one before: no compatibility in
either direction. v11 made the protocol agent-neutral (and carried no v10
data over); v12 sends a copy of each message per client of an identity (see
[Clients and copies](#clients-and-copies)).

---

## Part 1 — the phone wire

### Event kinds (storage classes)

| Purpose | Kind | Storage |
|---|---|---|
| Session-list heartbeat (`sessions`) | **30515** | NIP-33 replaceable, one per client (`d` = the copy's recipient tag); NIP-40 expiry 1 day |
| Live output / usage / partial text, terminal output and keystrokes | **24515** | ephemeral — never stored; `partial` goes to the clients watching that session and `terminal-output` to those watching that terminal, loss is recoverable (sync / re-request / `terminal-replay` / the completing entry) |
| Phone→bridge commands | **4515** | stored, NIP-40 expiry 1 h |
| Bridge→phone responses (sync chunks, acks, lifecycle, pairing) | **4516** | stored, NIP-40 expiry 1 h |

All content is NIP-44 encrypted between the bridge keypair and the phone
keypair — the phone's identity, or a session key it granted (see
[Session keys](#session-keys)). Every event the phone writes is signed by its
identity, and every event for the phone is `p`-tagged to its identity and
`c`-tagged with its recipient tag (see [Clients and copies](#clients-and-copies)):
identity is ALWAYS the event author's pubkey — payload claims (e.g.
`pair-request.pubkeyHex`) are display-only.

### Traffic-class subscription rules

The phone opens **three separate subscriptions**, one per storage class,
each for the bridges it is paired with (`authors`), its identity (`#p`) and
its own recipient tags (`#c`), with deliberately different `since` filters:

| Kind | `since` | Why |
|---|---|---|
| 30515 | **none** | Replaceable — the relay always has exactly this client's current heartbeat; any `since` risks filtering it out and falsely marking the machine offline. |
| 4516 | **`lastStoredSeen − 60s`** | `lastStoredSeen` is a persisted high-water mark advanced ONLY by stored (4516) events. High-frequency live output can never push it past a response the phone still needs. |
| 24515 | **none** | Ephemeral — the relay stores nothing, so `since` filters nothing. |

The stored cursor moves at command/response cadence, not at output cadence —
that is what keeps a burst of output from starving a response.

The bridge subscribes to 4515 from paired authors with
`since = lastSeen − 5s` (crash-gap grace). When the owner allows a terminal
over relays it subscribes to the live kind (24515) from the same authors
too, so a phone's keystrokes reach it there; off, the live kind is not
subscribed and a relay sees none. The relay therefore REPLAYS
recently processed commands after a restart — the bridge persists its dedup
event-id set alongside the cursor so the replay is a no-op.

### The agent catalog

Nothing in the wire names a particular coding agent. The heartbeat carries
`agents: AgentDescriptor[]` — per agent its `id`, `displayName`, `modes[]`,
`efforts[]`, `defaultMode`, `defaultEffort`, `defaultPersona`, `supports {models, usage,
providers, providerModels, interrupt, steer, fork, commands, plugins, mcp, tasks,
permissionRules, accounts, personas}`, `credentials[]` status,
`install` (below), `styleHash` (see [Agent styles](#agent-styles)) and
`version`, the agent's own release once a ready one has said it (shown where
the agent is described, so no session opens with a line naming it; about 15
bytes per agent in each heartbeat). Phones build every
picker from it and offer a feature only when the session's agent `supports`
it. Mode, effort and model values are opaque strings the bridge validates
against the catalog.

Defaults are reported, never left implicit: a session created without a mode
or effort records the agent's `defaultMode` / `defaultEffort`, and one created
without a model reports (in the session list) the model the agent runs it on.
The default model is per agent and can change with the agent's own
configuration, so it rides the `models` reply as `defaultModel` rather than
the catalog. The agent refuses a model it does not offer; the session then
fails with that reason.

An agent the bridge has but cannot run here (not configured) is not
advertised; creating a session on it fails with the reason.

`install` says whether the agent is on the machine: `{state: "ready",
removable?}` (`removable`: CodeDeck installed it and can remove it; absent
means false, and a missing `install` means ready), `{state:
"not_installed"}`, `{state: "installing"}` or `{state: "failed", reason}`.
An agent that is not ready is listed by name only, supports nothing, and
runs no session: creating one on it fails with the reason. A session the
bridge already has (one resuming after an agent host restart) waits while
its agent installs, and starts once it is ready or fails with the install's
reason. A phone changes it with `agent-action {agent,
action}` (`install` or `remove`) → `agent-ack {agent, action, success,
error?}`; the ack says the bridge took it up (or why not), and the install
itself shows in the next session list's `install`. Removing ends the
agent's sessions and deletes only what CodeDeck installed; an agent the
machine has of its own is not removable.

### Agent styles

An agent's sessions can look like its own terminal UI. Its `AgentStyle` is
a fixed set of knobs, each optional (an unset knob keeps the phone's own
look; an agent with no style looks like any other):

- `spinner {frames, intervalMs, bounce?}` while it works (`bounce`: played
  forward, then back); `workingWords` beside it, one per turn, and
  `workingCounter` (time and tokens beside the word);
- `toolGlyphs`, the glyph before a tool row by `ToolKind` wire name (`other`
  for every kind not listed), and `resultMark` before a result line;
- `userMessage {shape: "bubble" | "prompt" (+ mark) | "block"}` — an
  unknown shape is drawn as a bubble;
- `wordmark`, block-art lines (one character per terminal cell) shown on an
  empty session, with `wordmarkSplit` leading cells drawn muted for a
  two-tone logo;
- `accent` (`#RRGGBB`), worn only by the agent's own marks — the spinner,
  the working word, the wordmark — and `modeColors`, a colour by mode id,
  worn by the mark on the user's messages and by the mode in the composer;
- `modelTags`, a short tag by the model id a session reports
  (`claude-opus-5` → `O5`) for the session header; a model without one
  reads by its name in the agent's model list, else by its id.

Colours that mean a state (running, waiting, failed) stay the phone's. The
catalog rides every heartbeat and a style is about a kilobyte, so the
catalog carries only `styleHash`: the first 16 hex digits of the SHA-256 of
the style's JSON as `AgentStyle::hash` writes it (keys in declaration
order), the one definition of it. A phone that has no style under that
hash sends `agent-style-request {agent}`; the bridge answers that phone
alone with `agent-style {agent, styleHash?, style?}`, both absent for an
agent with no style or one it does not know. Phones cache styles by hash,
keep one only under the hash it really has, and ask only while a session of
that agent is on screen — so a style is fetched once per agent version,
shared by every bridge that runs it.

### Sessions

- **`pendingId == sessionId`.** `create-session {agent, …}` →
  `session-pending {pendingId}` → `session-ready {pendingId, session}` /
  `session-failed {pendingId, reason}`. The bridge uses the future sessionId as
  the pendingId; a pending placeholder is also resolved by the session simply
  appearing in a heartbeat's `sessions[]`. A bridge that restarts while a
  creation is pending answers it with `session-failed` at its first
  heartbeat.
- **Fork:** `fork-session {sessionId, seq}` creates a session that continues
  the source's conversation up to, not including, the prompt at transcript
  entry `seq` (the user's own message), answered as `create-session` is. The
  new session takes the source's agent, directory, model, mode, effort,
  persona and provider profile, its title with ` (fork)`, and its transcript
  entries before `seq`, renumbered from 1 and stored without being sent: a
  client fetches them as it fetches any transcript. The source is left as it
  was, and so is the working tree both share. The bridge refuses (as
  `session-failed`) while the source's turn runs, for an entry that is not
  the user's message, and for a conversation the agent never named. Forking
  at the first prompt needs nothing of the agent — the new session starts
  fresh — so every agent can; any later prompt needs `supports.fork`. The
  client puts the prompt back in the new session's composer.
- **Revert:** `revert-session {sessionId, seq}` takes the session back, in
  place, to before the prompt at transcript entry `seq`: the agent restores
  the files its edits changed since then and continues its conversation
  from the message before the prompt (`supports.revert`; with
  `supports.revertShell` what shell commands changed is restored too,
  otherwise a client says before the user confirms that it is not). The
  transcript stays append-only, so range sync never forgets a seq: once
  the agent answered, the bridge appends a `revert {toSeq, files}` entry,
  and a client folds the entries from `toSeq` up to it into one row (a
  later revert reaching further back folds an earlier one). The asking
  client gets `revert-ack {sessionId, seq, success, error?}`. The bridge
  refuses while the turn runs or a card waits, for an entry that is not
  the user's message or that a revert already took back, and for an agent
  without `supports.revert`; input is refused while the agent reverts.
  The client puts the prompt back in the composer.
- **Close:** `close-session {sessionId}` → `close-session-ack {sessionId,
  success}` (false: no such session). It stops the agent, deletes the
  agent's own conversation and the transcript, and leaves a tombstone so a
  copy still on a relay does not bring the session back.
- **Folders:** `create-folder {path, root?, requestId}` → `folder-ack
  {requestId, success, path?, error?}` makes a folder (git-initialised) at
  a path relative to the first workspace root, or to the named `root`, for
  a new session to start in. A folder already there answers success; an
  absolute path or one that leaves the root is refused with the reason.
- **Ordering:** each `sessions` list carries `rev`, strictly greater than the
  last one the bridge published (its clock in ms, kept ahead of the stored
  last one, so a restart or a clock set back cannot lower it). The same list
  arrives over every relay and the direct link, and may be re-published or
  replayed, so a phone applies a list only if its `rev` is greater than that
  of the newest one it applied for that machine (kept across restarts); an
  older one changes nothing and announces nothing.
- **Options:** `set-option {sessionId, option: mode|effort|model|persona, value}` →
  `option-confirmed {sessionId, option, value}`. A refused value publishes
  nothing (the phone keeps what it knew); a refused effort or model confirms
  the value still in force. `option-confirmed` is also sent when the agent
  changes its own mode (it entered plan mode, a plan approval switched it)
  or persona (the one it ran as was removed: it falls back to its default).
- **`turnStartedAt`:** while a turn runs (waiting on the user included),
  when it started, as an ISO 8601 time on the bridge's clock; absent
  otherwise. A turn need not start with the user's message (a background
  task's end can start one), so the bridge is what says it; a phone shows
  the time worked from it.
- **`committed`:** the session's folder got a git commit after the session
  started (the agent's own, caught at once, or one made by hand, caught
  within seconds); a phone shows it as a badge.
- **Resume:** every session in the bridge's registry comes back when the
  bridge starts. When its agent dies it is restarted (continuing the agent's
  conversation when it has one) up to twice, each with a `notice` entry.

### Transcript entries

`output {sessionId, seq, entries}` carries a run of consecutive typed
`OutputEntry`s, `entries[i]` being seq `seq + i`. The bridge sends what the
agent wrote in one go as one run, and the entries written while the relay
was still taking the previous event join the next one, up to what one event
holds unfragmented; a quiet session still sends each entry as it comes. Each
entry has a `timestamp` (ISO 8601 in UTC with milliseconds,
`2026-09-25T13:04:05.123Z`, like every timestamp on the wire), optional `subagent {label?, parentCallId?}` (`parentCallId`: the
`agent` call that started it, so a client can nest its steps under that call), optional `agentExtras` (the one
sanctioned escape hatch — agent-specific data no client depends on) and a body
tagged by `entryType`:

| `entryType` | What |
|---|---|
| `text` | conversation text; `role: user|agent` |
| `plan` | a proposed plan (markdown) |
| `thinking` | model reasoning; `redacted` when the provider withheld it |
| `tool_call` | `callId`, `toolName` (display only), `kind` (read, edit, delete, move, search, execute, think, fetch, switch_mode, agent — a sub-agent launch —, other), `title`, `locations`, `input` (the whole input as text, bounded; absent for a file change, whose `diff` carries it) |
| `tool_result` | `callId`, `text`, `isError` |
| `diff` | `path`, add/del/context `lines`, `truncated`, `callId?` (the call that made the change) |
| `todos` | the agent's plan, whole each time: `items[] {text, status: pending|in_progress|completed|cancelled, activeText?}` and the `callId?` that wrote it; the latest one is the plan |
| `background_task` | work left running beside the turn: `taskId`, `kind: shell|agent|other`, `title`, `status: running|completed|failed|stopped`, `callId?` (the call that started it), `summary?`; the latest entry for a `taskId` is where it stands |
| `permission_request` | a card: `requestId`, the tool, and `options[] {id, label, kind: allow_once|allow_always|reject_once|reject_always}`; optional `reason` (why the agent asks, in its words) `hook` (the hook that asked, e.g. `PreToolUse:Bash` — it asks every time, so no "always" option) and `hookPlugin` (the plugin that hook comes from, when exactly one loaded plugin and no settings file declares a matching hook) |
| `question` | one question of an ask: `requestId`, `index`/`count`, `question`, `header?`, `options`, `multiSelect` |
| `plan_approval` | a card: `requestId`, `options[]`; optional `revise` (the option that sends the plan back to revise, which the user's feedback may go with) |
| `resolved` | a card was answered or cancelled: `requestId`, `summary` |
| `notice` | `session_restart`, `session_died`, `session_failed`, `auth_error` |
| `status`, `error`, `turn_complete` | one-line status, an error, the end of a turn |
| `revert` | the session was reverted to before the prompt at `toSeq`: the entries from there up to this one are no longer the conversation; `files[]` the agent restored |

Clients branch on `entryType` and `kind`, never on tool names.

**Live text (`partial`).** While an agent writes a reply or its reasoning,
the bridge may send `partial {sessionId, key, entryType: text | thinking,
subagent?, offset, text}`: the characters of part `key` from `offset` on,
`offset` counted in UTF-16 code units. It is an ephemeral, unnumbered
message with no tags. Each carries only what is new since the last one; the
agent's driver coalesces its deltas so a part costs a few events a second,
never one per token. The `text` / `thinking` entry that completes the part
carries `part: key` and replaces the live row; an update whose `offset` is
not the row's length (one was lost) freezes the row until then, and the end
of a turn drops any row left over. An agent that does not stream sends no
`partial` and its entries carry no `part`. Today the drivers stream only the
main agent's reply: reasoning and a sub-agent's text are shown inside their
tool group, so the kinds stay on the wire for later but cost nothing now.

A `partial` goes only to the clients watching that session — the phone says
which one it shows with its `presence`, and shows live rows for no other —
so a backgrounded app and every session not on screen cost nothing per
piece. The cost is one `presence` per change of screen (the phone coalesces
rapid changes into one) and, for a client that starts watching a session
mid-part, one `partial` per live part to catch it up: the bridge keeps what
it passed on for each part, up to 256 KiB, and resends it whole from
`offset` 0. The phone takes a piece from offset 0 as replacing the row, so
the row is complete at once instead of waiting for the entry that completes
the part. Past that size nothing is kept, and the row stays empty until
that entry.

**Cards.** Every `permission_request`, `question` group and `plan_approval` is
closed by exactly one `resolved` entry with the same `requestId` — answered,
timed out (after an hour), interrupted, or cancelled because the agent died.
Answers: `permission-response {requestId, optionId}`,
`plan-response {requestId, optionId, feedback?}` (`feedback` only with the
card's `revise` option; the bridge records it as the user's message),
`question-response {requestId, index, answer: {kind: options, selected} | {kind: text, text}}`.
Plain `input` while a question is pending answers its first unanswered
question.

### Transcript sync

`sync-request {sessionId, haveRanges}` → `sync-begin {syncId, seqHigh, ranges}`
→ `sync-chunk {range, entries}` (acked with `sync-ack {syncId, ranges}`)
→ `sync-end {deliveredRanges}`.

- The bridge cuts the missing seqs into chunks by the size of their entries,
  up to what one event holds unfragmented: many short entries share a chunk,
  a long one may take one alone. A chunk's `range` may cover seqs it has no
  entry for (pruned), which the phone then has as far as sync goes.
- Each range in a `sync-ack` is exactly one chunk's `range`. One ack may
  cover several chunks: every command is signed by the phone's identity,
  possibly in an external signer, so a phone batches the acks for chunks
  that arrive together instead of signing one per chunk. The bridge waits
  10 s for acks before resending a pass, so a batch must go out well
  within that.

- Seqs are assigned once by the bridge and are **never renumbered**; they
  continue across bridge restarts. A seq that arrives twice with different
  content is a contract violation (phones detect and count it).
- **`sync-begin.ranges` is advisory.** The truth is
  `sync-end.deliveredRanges` — only what the phone acked. Phones re-request
  the difference on the next connect.
- Unacked chunks are resent twice with a doubling wait, then reported
  honestly.

### Input

`input {sessionId, text, inputId?, queue?}` → `input-ack {sessionId, inputId}` or
`input-failed {sessionId, inputId?, reason, detail?}`:

| Reason | Meaning |
|---|---|
| `no-session` | The bridge knows no session with this id. |
| `error` | The session exists but is not running — or, with `detail`, a queued message it refused (a session holds at most 50). |
| `file` | An `upload-file` the bridge could not receive; `detail` says why, for a person to read. |

The bridge writes the user's transcript entry itself (agents do not reliably
echo input) and drops an agent's echo of it.

**Steer or queue.** A message sent while a turn runs reaches that turn at the
agent's next step, for agents with `supports.steer` (every agent today);
others take it once the turn ends. With `queue: true` the bridge holds it
instead — the same for every agent, since the queue is the bridge's, not a
driver's:

- It is held while a turn runs, a card waits on the user, or earlier queued
  messages are still held; otherwise it goes at once. `input-ack` then says
  it is held, and the session's listing carries it in `queued: [{id,
  preview}]` (its `inputId`, or the bridge's own id when it had none; the
  first 200 characters, `…` after a cut — the whole text stays with the
  client that wrote it).
- When a turn ends, the next one goes, one per turn, in order; its
  transcript entry is written then, not when it came.
- A stop, an agent restart or a bridge restart leaves the queue held: the
  turn it waited behind did not end that way, and a stop never starts work
  by itself. It goes again once the user's next message has gone and that
  turn ended. Held messages are kept on the session's record, so a restart
  loses none the bridge acknowledged.
- `queued-action {sessionId, inputId, action}` acts on one: `send-now` sends
  it as a plain `input` would go (into the running turn, or as a new one)
  — except while a question waits, which would take it as its answer, so it
  stays held — and `remove` drops it. No reply but the next listing; an id no longer held is
  ignored. A resend under a held id is held once.

`interrupt {sessionId}` stops the running turn. `stop-task {sessionId,
taskId}` stops one background task, for agents with `supports.tasks`; the
task's next `background_task` entry says it stopped.

### Attachments

With the `files` capability, a phone attaches a file of any kind to a session
with `upload-file {sessionId, filename, mimeType, text, …}` in one of two
shapes: `{hash, url, key, iv, sizeBytes}` for a file it uploaded, AES-256-GCM
encrypted, to the user's own Blossom server (the key travels only in this
message), or `{uploadId, base64Data, chunkIndex, totalChunks}` pieces through
the relays when no server is set (or it failed). The bridge saves the file
under its own name in `<first root>/.codedeck/uploads` and runs `text` with
the path added as the session's next input — an image to be looked at, any
other file named. At most 25 MiB; a relay-only upload must fit 200 chunks.

Both shapes take an `inputId` (every chunk of one upload the same), and the
bridge answers the file as it answers an `input`: `input-ack` once the file
is in the session, `input-failed` when it is not — `error`/`no-session` at
the first piece for a session that cannot take it, `file` with a `detail`
when the download, its hash or the bytes failed, or saving them did. A
sender stops at its file's first answer (a piece already on its way may be
answered too); a sender with no `inputId` gets none. A partial upload idle
for a minute is dropped without an answer — the sender's own wait has ended
it, and a retry must not hear the old attempt's failure. A file that reached
the session is remembered by its `inputId` for a day (not across a bridge
restart): a resend under it is acknowledged at its first piece and not
delivered again, so a sender that heard nothing keeps the id and sends
again.

### Terminal

With the `terminal` capability — which a bridge advertises only when its
owner has terminals switched on, unlike `files` and `session-keys` — a phone
opens a real shell on the bridge's machine:

- `terminal-open {openId, cols, rows, session?}` opens one. `openId` is the
  phone's own, echoed in the answer, so it can match a reply to the request
  that earned it; `session` starts the shell in that session's directory
  (the phone never names a path). Answer: `terminal-opened {openId, term,
  shell}`, or `terminal-exited` with `openId` and a refusal `reason`
  (`limit`, `not-allowed`, `disabled`).
- `terminal-input {term, seq, data}` types into it, writer only. `seq` counts
  up by one from 1 **per terminal and per device**: the bridge applies input
  in that order and drops a `seq` it has already applied, and a device's
  count only ever grows — a takeover does not start it over — so a relay
  replaying a signed event types nothing twice however many writers came in
  between. `data` is base64 of the bytes (a key press need not be valid
  UTF-8). It rides **LIVE_KIND (24515)**, ephemeral like the output — a
  keystroke is never stored on a relay. `terminal-input-from {term, seq}`
  says resend from `seq`: the first one that never arrived, or — to a device
  that has just taken the pen — the seq its own count resumes at, which the
  phone adopts.
- `terminal-output {term, offset, data, replay?}` is what the shell wrote,
  `data` base64 and `offset` the byte offset of its first byte in everything
  this terminal has output. Also LIVE_KIND, and like `partial` it goes ONLY to
  the present clients watching that terminal (`presence.watchingTerminal`) — a
  client that missed a run reattaches with `terminal-replay {term, from}`,
  which resends the output from `from` and what follows, read-only. `replay`
  is set (true) only on the bridge's answer to that request: its `offset` may
  be past `from` when the bridge no longer holds those bytes, and the client
  takes it from there.
- `terminal-resize {term, cols, rows}`, `terminal-takeover {term}` (become
  the writer) and `terminal-close {term}` (hang up).
- `terminal-exited {term?, openId?, code?, reason, device?}` says a terminal
  is gone: `exit` with the shell's `code`, or `killed` / `closed` / `idle` /
  `transport` / `restart`; the vocabulary is open, and a phone shows an
  unknown reason as "ended". `openId` is set instead of `term` when an open
  was refused, `device` when it was refused for that device.
- `terminal-event {term, what, device, name?, via, at}` tells EVERY present
  client of the identity what happened (`opened`, `attached`, `takeover`,
  `closed`, `exited`), with the device that acted, its `name` and how its
  command arrived (`via`: `direct`, `onion` or `relay`), so a phone that did
  not act learns at once — takeovers and closes are audited this way.
- The heartbeat's `terminals[]` (`TerminalInfo {term, shell, opened, device,
  name?, writer, cols, rows}`) lists what is open, so a phone shows one it
  did not open. It lists only the receiving identity's OWN terminals: a
  terminal belongs to the identity that opened it, so another identity's
  heartbeat does not name it at all — not its id, its shell, nor the device
  running it. An identity with a terminal open receives a heartbeat event of
  its own, carrying the same `rev` as the shared list; an identity with none
  receives the shared list unchanged.
- **The device id** names a client across its key rotations: the first 16
  bytes, in hex, of `sha256("codedeck/device\0" + first session key + "\0")`,
  the FIRST key the client granted this bridge — the one its `replaces`
  chains back to (`crates/protocol/src/recipients.rs` pins it). Re-pairing or
  reinstalling makes a new device.

### Credentials

`set-credentials {agent?, values: {id: secret | null}}` → `credentials-ack
{agent?, success, credentials[] status}`. `agent` scopes the write to that
agent's advertised credentials; absent = the bridge's own (a GitHub token). An
id outside the scope refuses the whole write. A string sets, `null` clears, an
unlisted id is unchanged. A value the bridge's environment provides wins
(`fromEnv`) and the phone cannot clear it. **Secrets ride the wire only on
this message, inbound; status only ever goes out.**

### Custom provider profiles

Phone-managed, bridge-stored profiles of another endpoint: a provider's own
API, or a gateway in front of several. Each is for one `agent` — the
endpoint must speak the API that agent uses, and one that speaks one
agent's need not speak another's. What a profile does is the agent's
catalog entry:

- `supports.providers`: a session can be bound to one of the agent's
  profiles (`create-session.providerId`), which then serves the whole
  session;
- `supports.providerModels`: the agent's profiles add their models to its
  own model list, beside every provider it already has; a session picks one
  as any other model, and is never bound.

Messages:

- `set-provider-profile {profileId, profile | null}`: upsert or delete (`null`
  deletes). `profile.agent` names an agent with either flag. `profile.authToken`
  is tri-state: absent = keep, `null` = clear, string = set. The base URL must
  be https, or http to this machine (`localhost`, `127.0.0.1`, `[::1]`) or to
  an IP address of the user's own network (10/8, 172.16/12, 192.168/16,
  100.64/10, fc00::/7 — addresses, never names) — the bridge never stores
  another, and refuses to start a session on one written before that rule.
- `profile.modelsFromProvider: true`: the phone lists no models; the agent
  host reads them from the endpoint's `/v1/models` (`/models` when the base
  URL already ends in `/v1`), signing in as the profile's agent does, with
  the profile's token, on every save, and the bridge stores at most 200. No
  redirect is followed, and the save is refused when the list cannot be read
  or is empty. A `defaultModel` the list does not name is dropped. The stored
  profile reports the flag back, so a later save (with the token kept) reads
  the list again. A model read so keeps, when the endpoint says, the
  `provider` a gateway routes it to (the part of the id before its first
  `/`, which stays in the id) and its `contextWindow`; phones group such a
  model under "profile · provider".
- The token is checked by the profile's agent, with the smallest request on
  the API it speaks (`tokenValid` in the ack).
- For an agent with `supports.providerModels`, a save waits on the agent
  taking the new list: a profile it leaves out (its own provider, or an
  older profile, has the name) is not saved — the earlier version stands —
  and the ack carries the agent's reason. A stored profile the agent leaves
  out later (after an operator adds a provider of that name) carries the
  reason as `error` in `provider-profiles`.
- A profile stored before profiles named their agent has an empty `agent`:
  no agent uses it until a save names one.
- `provider-profiles-request` → `provider-profiles {profiles[]}` to the asking
  phone; after every change the bridge broadcasts the new list to all phones.
- `provider-profile-ack {profileId, success, tokenValid?, error?}`;
  `tokenValid` absent = the check could not run.
- `create-session.providerId` binds the session to a profile for its whole
  life. The profile is looked up at every start, so a rotated token reaches
  restarts and a deleted profile ends the session loudly — never a silent
  fallback to the agent's own account.

The token never leaves the bridge: phones see `hasToken` only. No `usage` is
published for provider-bound sessions (the numbers would be priced for the
wrong provider).

### `models`

`models-request {agent}` → `models {agent, models[], defaultModel?, error?}`.
Each model is `{id, label?, provider?, efforts?}`: `provider` names who serves it (an
OpenCode provider, a router's channel such as `OpenCode Go`), since the same
model can be offered by more than one. `efforts` are the model's own
reasoning levels, from an agent whose levels differ by model: its catalog
entry lists no `efforts`, the phone offers the session model's instead, and
the bridge leaves checking a level to the agent. An empty list always comes with an `error` saying why, so the phone can tell
"no answer yet" from a lost message. Models are correlated by the machine that
sent them (the event author), never by a payload field.

### `usage`

`usage-request {sessionId}` → `usage {sessionId, usage}`, for agents with
`supports.usage`; the phone asks when a session opens, after each turn, and
when the context sheet opens. `usage` is `{available, plan?, windows[]
{label, utilization?, resetsAt?}, sessionCostUsd?, context?, fetchedAt}`:
the plan's limits (`available` false when the agent has none to report), the
session's cost, and `context` — what fills the window, as the agent counts
it: `usedTokens`, `windowTokens`, `categories[] {name, tokens, kind: used |
free | buffer | deferred}` in the agent's order (`buffer` is the reserve kept
for compaction, `deferred` what loads only on demand and sits outside the
window), and `groups[] {name, tokens, items[] {name, tokens}}`, the lists
behind some parts (each MCP tool, each memory file). Provider-bound sessions
get no `usage` (above).

### `commands`

`commands-request {sessionId}` → `commands {sessionId, commands[], error?}`,
for agents with `supports.commands`. Each command is `{name, description?,
argumentHint?}`; `name` has no leading slash and may be namespaced
(`plugin:command`). The bridge asks the agent every time — a session's
commands change while it runs (plugins, skills) — and answers an unknown,
stopped or command-less session at once. As with `models`, an empty list
always carries an `error`. A command runs by sending `/name args` as plain
`input`; the agent's driver turns it into whatever its agent needs.

### `personas`

Some agents carry named configurations of their own — instructions, a
model, tools they may never use — that a session can run as (OpenCode's
primary agents, from `.opencode/agents/*.md` in a project or the machine's
global configuration). For agents with `supports.personas`:

- `personas-request {agent, sessionId?}` → `personas {agent, sessionId?,
  personas[], error?}`: with a session, those it can switch to (its
  project's and the machine's); without, the machine-wide ones a new session
  can start as anywhere. Each is `{id, label, description?, color?}`
  (`color` a `#RRGGBB` the client may ignore). As with `models`, an empty
  list always carries an `error`; a stopped or unknown session is answered
  at once.
- `set-option {option: persona}` switches who runs the session;
  `create-session {persona}` names one to start as. A persona the session's
  directory lacks leaves the agent's `defaultPersona`, and the session says
  so in its transcript; the session listing's `persona` is always the one
  it runs as.

A persona is **who** runs the session; the mode stays **how much** it may
do without asking. What the persona forbids holds in every mode, the
auto-approve one included.

Cost: one small request and reply when a running session is opened and each
time its options are opened, and one when an agent's page is opened —
never on a timer, never pushed.

### `plugins`

For agents with `supports.plugins`, a phone lists and changes the agent's
plugins on the bridge's machine (all its sessions share them):

- `plugins-request {agent, available?}` → `plugins {agent, installed[],
  marketplaces?, suggestedMarketplace?, toggles, available?, error?}`. `installed[]` is `{id, name,
  marketplace?, version?, description?, enabled}`; `available` (only when
  asked for) is what the known marketplaces offer and is not installed,
  `{id, name, marketplace, description?, installCount?}`. An agent without
  marketplaces — it installs plugins by package name — sends no
  `marketplaces`; `toggles` says whether a plugin can be switched off without
  uninstalling it. A list that could not be read comes empty, with `error`.
  An agent with marketplaces may name `suggestedMarketplace {name, source}`,
  the one to start from, which the phone offers while none is added
  (`add-marketplace` takes its `source`).
  An agent without them may also write `installHint` and `installNote`, both optional
  driver text carried unchanged, so the phone can word its install form
  without knowing which agent it is: `installHint` is what `install` takes,
  shown as the field's placeholder (e.g. "npm package name"), and
  `installNote` is one sentence on where an install comes from and how a
  change reaches sessions. Both are meaningful only when `marketplaces` is
  absent.
- `plugin-action {agent, action, target}` → `plugin-ack {agent, action,
  target, success, error?, message?}`, then (when done) the new `plugins`, to
  every phone — with the fresh `available` when the change was to a
  marketplace (add, remove or update), since that alters the catalog.
  `action` is `install`, `uninstall`, `enable`, `disable`, `update` (target:
  a plugin `id` — update brings an installed plugin to its marketplace's
  latest version; `install` takes a package name where there are no
  marketplaces) or `add-marketplace` (target: `owner/repo` or a URL),
  `remove-marketplace`, `update-marketplace` (target: its name). The bridge
  refuses a target that is empty, starts with `-` or holds control
  characters. `message` is what was done, in the agent's words, when it says
  (e.g. an update's from/to versions). How a change reaches sessions is the
  agent's: Claude Code reloads its plugins in place; OpenCode reloads,
  restarting its running sessions; Qwen Code loads its extensions as a
  process starts, so sessions started after the change have it.

### `mcp`

For agents with `supports.mcp`, a phone manages the agent's MCP servers on
the bridge's machine and switches them in a running session. The agent's own
configuration is the library — Claude Code's user scope, OpenCode's global
config — so a server added here also works in that agent's terminal, and one
added there shows here. The bridge keeps no MCP state.

A server is `McpServerSpec {name, transport}`: `transport` is `{type:
"stdio", command, args?, env?}`, `{type: "http", url, headers?}` or `{type:
"sse", url, headers?}`. A name is 1–64 letters, digits, `-`, `_` or `.`,
starting with a letter or digit; a command must not start with `-`; a URL is
`http(s)://`. `McpServerSpec::problem` is that rule set, applied by the phone
before sending and by the bridge on receipt.

**Secrets flow one way.** Env and header values (a bearer token, an API key)
ride phone → bridge only, cross the host link as `Secret` (with the args and
the URL), and are written into the agent's config. Nothing sent back carries
them: `McpServerInfo {name, transport, target, envKeys?, headerKeys?,
enabled}` names a stdio server's program (not its args) or a remote server's
URL without user info, query or fragment, and only the names of what is set.
Changing a secret means adding the server again.

- `mcp-request {agent}` → `mcp-servers {agent, servers[], toggles, error?}`.
  `toggles`: a server can be switched off without removing it (OpenCode;
  Claude Code and the DeepSeek Harness have no such switch). A list that could
  not be read comes
  empty, with `error`.
- `mcp-action {agent, action, servers?, names?}` → `mcp-ack {agent, action,
  names, success, error?}`, then (when done) the new `mcp-servers` to every
  phone. `add` takes up to 50 `servers` (a name that exists is replaced);
  `remove`, `enable`, `disable` take `names`. One bad server refuses the
  whole action. Running sessions pick the change up (Claude Code reloads in
  place; OpenCode reloads, restarting them; the harness attaches its servers
  as it starts, so its next process uses the new list).
- `session-mcp-request {sessionId}` and `session-mcp-toggle {sessionId, name,
  enabled}` → `session-mcp {sessionId, servers[], toggles, projectWide,
  error?}`, each server `{name, status, error?, tools?}` with `status` one of
  `connected`, `pending`, `failed`, `needs-auth`, `disabled`. With
  `projectWide` (OpenCode) a switch applies to every session of the agent in
  the same project. A server wanting an OAuth sign-in reports `needs-auth`;
  the sign-in is done on the machine.

Phones also import servers from the JSON other clients use (`{"mcpServers":
…}`, VS Code's `servers`, OpenCode's `mcp`, or a bare name → config map):
`client_core::mcp_import` turns it into specs, reporting each entry it
cannot add.

### `permission-rules`

For agents with `supports.permissionRules`, an "always allow" answer on a
permission card becomes a rule the agent keeps for the project, outliving the
session that made it: every later session there runs a matching call without
asking — over the mode the session runs in — until the rule is removed.
OpenCode keeps them in its database (they survive its restarts). A phone
lists and revokes them; the bridge keeps no rule state.

- `permission-rules-request {agent}` → `permission-rules {agent, rules[],
  error?}`, each rule `PermissionRule {id, project, tool, pattern,
  createdAt}`: the project's directory, the tool in the agent's own name
  (`shell`, `edit`), the pattern a call must match in the agent's own syntax
  (`git status *`, `*` for every call), and when it was saved (ms).
- `permission-rules-remove {agent, ids}` (1–200 ids) → the `permission-rules`
  after. An id the agent no longer has is skipped, not an error.

Both are answered to the asking client only: the page that asked is the only
one showing the rules, and nothing else fetches them. When the rules could
not be read or removed, `rules` is empty and `error` says why; a phone keeps
showing what it had. Cost: one command and one reply per page opening or
removal, never sent unasked.

### `accounts`

For agents with `supports.accounts`, a phone gives the agent access to
providers on the bridge's machine — a key, or a sign-in to a subscription —
through the agent's own API, so it takes effect on the running agent with
no restart. The agent's store keeps the keys and tokens; nothing sent back
carries one. The bridge keeps no account state beyond who started each
sign-in.

An `AgentAccount {id, name, methods?, connections?}` is one provider.
A method `{id, kind: key|sign-in, label?, fields?}` may ask questions first:
a field `{key, title, description?, required?, options?, placeholder?,
default?, when?}` is asked only when every condition `{key, value, not?}` in
`when` holds (an answer equal to `value`, or with `not` different), and a
field not asked is not required. A connection `{id, label, kind: key|sign-in|env,
active?, removable?}` is one access the provider has; `env` (a variable of
the machine's environment) cannot be changed from a phone.

- `accounts-request {agent, all?}` → `accounts {agent, accounts[], all?,
  error?}`: the accounts with a connection, or with `all` every provider the
  agent can connect (OpenCode: about 230, some 25 KB — asked only by the
  picker that shows them).
- `account-action {agent, account, action}`, `action` tagged by `kind`:
  `key {method, key, label?, answers?}`, `activate {connection}` and
  `remove {connection}` → the connected `accounts` after;
  `sign-in {method, label?, answers?}` → `account-sign-in {agent, account,
  status: started, attemptId, attempt}` where `SignInAttempt {attemptId,
  url, instructions, expiresAt, pasteBack?}` says what to do; `finish
  {attempt, callbackUrl}` and `cancel {attempt}` → `account-sign-in` with
  where it stands. A sign-in that started ends with one more
  `account-sign-in` (`complete`, `failed`, `expired`, `cancelled`).

A device sign-in shows a code to enter on any device, and the agent watches
the provider itself. One whose provider sends the browser back to the
machine's loopback is `pasteBack`: the phone pastes the address its browser
failed to open (`finish`), and the agent opens it on the machine — only when
it is that sign-in's own origin and path (the bridge refuses anything that
is not `http://` on loopback first). `key` and `callbackUrl` are secrets:
phone → bridge only, `Secret` to the host, never logged.

Everything is answered to the asking client only. When an action could not
be done, `accounts` comes with `error` (and nothing in `accounts`, so a
phone keeps showing what it had) or `account-sign-in` with `failed`. Cost:
one command and one reply per page opening or change; a sign-in is two
replies (started, ended) whatever it takes — the agent host watches it
locally, nothing polls across the wire.

### Pairing

A pairing window is a time-boxed subscription with **no author filter** — the
only way an unpaired phone reaches the bridge — plus a QR:
`codedeck://pair?npub=…&relays=…&machine=…&token=…`.
Only a `pair-request` echoing the window's one-time token pairs. A successful
`pair-ack` carries `relays` and `host`: the phone keeps the machine's relays
(the pairing's own plus the ack's) and reaches it over them from then on. Rejections (`bad-token`,
`window-closed`) are answered at most five times per ten minutes. A
`pair-request` may carry `sessionKey` to grant the first session key with
the pairing; the `pair-ack` is then already encrypted to that key.

### Clients and copies

An identity may run any number of clients — phones, desktops, several of
each — and each holds its own session key, so a bridge knows a client by its
key. A bridge encrypts a message once per client it is for, to that client's
newest key, and tags each copy with its **recipient tag**: `c` = the first 16
bytes, in hex, of `sha256("codedeck/recipient\0" + bridge pubkey + "\0" +
key + "\0")` (`crates/protocol/src/recipients.rs` pins it). Both ends derive
it; a relay can link neither the tags of one client at two bridges nor a
client's tags before and after a key rotation.

- **Who gets a copy.** A reply to a command (an ack, a list, the heartbeat a
  `refresh-sessions` asks for, a sync's begin, chunks and end) goes to the
  client whose key encrypted the command, alone. Everything else (the
  heartbeat, cards, session changes) goes to each client *present* now —
  except live text (`partial`), which goes only to the present clients
  *watching* that session (see Presence). An identity that has granted no
  key (or is not paired) is addressed as itself, with the identity's own
  tag.
- **Presence.** Any command keeps its client present for 25 minutes
  (`PRESENCE_LEASE_SECS`); a running client with nothing else to say sends
  `presence {watching?}` every 10 (`PRESENCE_RENEW_SECS`), and
  `presence {away: true}` when it stops, which ends its lease at once.
  `watching` is the session whose live text this client shows — `null` or
  absent meaning none. Every `presence` sets what a client watches (a
  renewal says it again), `away` clears it, and any other command leaves it
  as it was. A client that has not said — one that
  has just connected, or whose bridge has just restarted — gets every
  session's live text, so nothing on its screen is left frozen while it is
  being asked. A client away gets nothing; when it is back its first
  command (or `presence`) earns it a heartbeat of its own, and it syncs
  what it missed. A restarted bridge counts every client present for the
  renewal period and a minute.
- **Reading.** A client subscribes with the tags of its live keys and of its
  identity, and drops any copy tagged otherwise, before decrypting it.
- **The heartbeat** is addressable per copy: `d` = its recipient tag, so a
  client's latest heartbeat stays on the relay whatever the others get; a
  heartbeat split into fragments gives fragment `i` the `d`
  `sha256("codedeck/fragment\0" + tag + "\0" + i + "\0")[..16]`, so it
  replaces fragment `i` of the previous one. Heartbeats expire after a day,
  clearing a gone client's or bridge's and the fragments a shorter one left.
- An identity keeps at most 16 clients; a new one past that drops the client
  heard from least recently.

### Session keys

A phone whose identity key lives in an external signer (NIP-55) should not
ask it to decrypt every message. It grants a local key, once:
`session-key {sessionKey: {pubkeyHex, bridgePubkeyHex, expiresAt, replaces?, label?}}` (or
`sessionKey` on its `pair-request`). `label` is the device's name as its user
set it (the phone's model by default) — display only, for the bridge's audit
and allowlist; what the bridge trusts is the device id it derives from the
client's first key (see [Terminal](#terminal)). `bridgePubkeyHex` names the one bridge
the grant is for; a bridge refuses a grant naming another, so a grant one
bridge saw cannot be replayed to a second. A session key only ever keys NIP-44 payloads; it never
signs. Every event keeps the same parties — the phone signs everything it
publishes (commands, grants, relay AUTH, image-server auth) with its
identity, and the bridge `p`-tags everything to the identity — so allowlists
on relays and image servers only ever see the identity. From the grant on:

- the bridge reads a command's payload encrypted with any live key of the
  identity's clients (a client's newest, or the one it replaced), or with
  the identity itself;
- a grant of a key the bridge does not know adds a client; one naming the
  key it `replaces`, sent encrypted with that key, moves that client to the
  new key (only the client holding a key can retire it; a `replaces` sent
  otherwise is ignored). Granting a key again may move its lapse later,
  never earlier. Each client's copy is
  encrypted to its newest key; the first heartbeat after the grant is the
  client's confirmation;
- `expiresAt` (seconds) is at most 30 days ahead; a client whose key lapses
  is dropped, and an identity left with none is encrypted to again. The
  phone grants a new key before then;
- an event authored by a session key is not heard (only paired identities
  are); a grant naming a key the bridge already knows for anyone (a paired
  identity, another identity's client, its own) or that a client rotated
  away from is refused.

A phone grants a session key to a bridge advertising `session-keys`, or to
one it has not heard from yet (a bridge that does not honour grants never
confirms one, and the phone goes on with its identity). A bridge answers a
grant with its heartbeat, so a phone with no key at a bridge grants before
sending anything else, and needs nothing the bridge wrote to its identity
before then. A message a bridge it granted a key copies to its identity
(the recipient tag says so) tells the phone the bridge has no live key for
it, and it grants again.

Renewal is rotation: a phone never extends a key's life by granting it
again. Every grant of a key runs until the same `expiresAt`, the key's own;
a month before it, the phone makes a fresh key and grants that to each
bridge (under the key the bridge holds, so the grant itself stays
readable), naming the key it replaces. It keeps the previous key, and keeps
encrypting to a bridge with it, until that bridge confirms the new one by
encrypting to it; once every bridge has, or its grants lapsed, the previous
key is deleted.

### Direct link

A bridge may also serve its phones directly, over its own WebSocket (LAN,
VPN, or an onion service), besides the relays. It carries the SAME signed
events, nothing else: no REQ/EOSE, a handshake and then events both ways.
Pairing still happens over the relays, and the bridge keeps publishing
everything there too, so a phone falls back to the relays whenever no direct
endpoint answers. Both sides drop an event they have seen by its id, so one
arriving both ways is handled once. `crates/protocol/src/direct.rs` is the
spec.

- **Discovery.** The heartbeat's `direct {endpoints, certSha256?}` lists
  where to connect, in order. `wss://` endpoints serve a self-signed
  certificate the phone pins by `certSha256` (no CA, any host name: private
  addresses and VPN names work); `ws://` is allowed only for `.onion`. The
  heartbeat is signed by the bridge and encrypted to the phone, so the pin
  is as authentic as the pairing. While the phone routes through Orbot it
  only uses `.onion` endpoints.
- **Frames**, each a JSON array in one text message:
  `["CHALLENGE", c]` (bridge, on connect) → `["HELLO", auth, since,
  recipients]` (phone, within a minute:
  `auth` a kind-22242 event signed by its identity, tagged
  `["challenge", c]`, `created_at` within 10 minutes; `recipients` the
  recipient tags it reads, at most 8) → `["READY"]` or
  `["CLOSED", reason]`. Then `["EVENT", event]` both ways, each phone event
  answered with `["OK", id, accepted, message]`.
- After `READY` the bridge sends what it published for that identity since
  `since` (seconds; it keeps an hour of it), then everything new — only the
  copies tagged with one of the `recipients`, never another client's. It
  takes command events (4515) and terminal input on the live kind (24515),
  each authored by the identity that said `HELLO`; the engine accepts only
  `terminal-input` on the live kind, so nothing else can ride it in.

### Web page sign-in

The bridge serves a web page on its direct link's `wss://` port (the
bridge's side is in [`BRIDGE.md`](BRIDGE.md#web-page)). A browser signs in
with a paired phone, never a password: the page shows a code of 8
characters (`ABCD-EFGH`, from an alphabet without look-alikes) and a QR of
`codedeck://web-sign-in?machine=<npub>&code=<code>`.

- `web-sign-in {code}` (phone → bridge, a signed command like any other).
  The bridge reads the code in any case, with or without its dash, and
  matches it against the codes its page is showing: each works once, for
  5 minutes.
- `web-sign-in-result {code, signedIn}` to the asking client. `code` is the
  code exactly as the phone sent it, so the phone can tell which attempt
  this answers; `signedIn` false means mistyped, expired or already used.
- A phone sends a scanned code only to the machine its QR names: a code
  shown by one bridge must never sign in another's page.

The phone can also see and end the browsers already signed in, the same thing
the page's own `GET /api/browsers` and `POST /api/browsers/sign-out` do:

- `web-browsers-request {}` (phone → bridge, a signed command like any
  other). No fields. Sent when the user opens the screen that lists them,
  never on a timer: the list changes only when a browser signs in or out, so
  nothing else would make it stale.
- `web-browsers {browsers}` to the asking client. Each entry is `{id, by,
  sinceMs, lastSeenMs, expiresMs, peer, agent}`: `id` is the browser's short
  public id — the first 16 hex characters of the SHA-256 of its signing key,
  never the session token — `by` is the npub that signed it in, the three
  times are ms since the Unix epoch (`expiresMs` the moment it lapses: the
  sooner of 30 days after its sign-in and 7 days after it last signed
  anything), `peer` the address it came from and `agent` its `User-Agent`
  (cleaned and bounded). Oldest signed in first; empty when the bridge runs
  no web page.
- `web-browser-sign-out {id}` (phone → bridge). Ends the browser whose page
  id is `id`; any paired client may end any of the owner's browsers. Answered
  with `web-browsers`, the fresh list — a sign-out is confirmed by the list it
  produced, and an id that matched nothing is answered with the list as it is,
  not an error.

Cost: two small command-class events per sign-in, one request and one response
per screen opening, and the same again per sign-out; nothing while the screen
is closed.

### The browser's stream

A signed-in browser drives sessions over a wire of its own, not Nostr: the
page is reached only over TLS on the direct listener, so the browser sends
the same `PhoneToBridge` messages as JSON and gets the same `BridgeToPhone`
ones, unencrypted, on one WebSocket (`/api/stream`). Each frame it sends is
signed by a WebCrypto P-256 key the browser made at sign-in, whose public
half `POST /api/sign-in` bound to the code before the phone approved it.
`crates/protocol/src/web.rs` is the spec (frames, the signed input, the key
and signature checks), its frames are in the corpus (`webFrames`), and
[`WEB-CLIENT.md`](WEB-CLIENT.md) is the design: the threat model, what a
browser may send (`bridge_core::browser_may_send`), the lifetimes.

Cost: none on the relays and none for a phone. A browser's copies are neither
encrypted nor signed, live text goes only to the session on its screen, and a
browser that stops reading is closed, never waited on.

### Version and capabilities

Every message, both ways, carries `v`: its sender's protocol version (12),
first in the object. The codec stamps it and the decoder checks it before
the body: a message of another version, or of none, is refused as such
(`DecodeError::Version`) rather than read by the wrong version's rules. Two
ends of different versions cannot talk; each says so instead of failing at
random. A `chunk` fragment carries no `v` of its own — the message it
reassembles into does.

Within one version, additions do not break an older peer. Unknown fields are
ignored. The open vocabularies a bridge or agent may grow decode an unknown
value as a catch-all instead of failing the whole message: an entry type as
`unsupported` (it keeps its seq; the phone says it needs an update to show
it), a tool or task kind as `other`, a notice kind as `other` (its text still
shows), and an MCP status, session state, install state, terminal end
reason, terminal event kind or terminal via as `unknown` (an agent in an
unknown install state runs no session; a terminal with an unknown reason is
shown as ended). A known value with a
missing or mistyped field is still an error.

The heartbeat carries `capabilities[]`, what this BRIDGE offers; what an
AGENT can do is catalog data (`supports`). Each capability gates something
a phone does, and a string is added only when a phone relying on it against
a bridge without it would otherwise fail:

- `files`: the phone shows the attach control only when present;
- `session-keys`: the phone grants a session key only when present;
- `terminal`: the phone shows the terminal only when present (a bridge that
  has terminals switched off does not advertise it).

### Oversize-event fragmentation (`chunk`)

A bridge→phone message whose encoded JSON would exceed one event's `content`
cap (65535 B) is split into N independently encrypted `chunk` events
(`{cid, i, n, part}`) and reassembled by the receiver *before* decode — `seq`
and every semantic field are identical to the unfragmented form. Each
fragment carries the copy's recipient tag (and, for a heartbeat, its own
`d`). `chunk` is not a message type (`crates/protocol/src/chunking.rs`).

### Packed payloads

Before it is fragmented and encrypted, a bridge→phone message of 1 KiB or
more is packed when that makes it smaller: `~` followed by the base64 of
its raw deflate stream (`crates/protocol/src/packing.rs`). Wire JSON repeats
itself, so a packed message is typically several times smaller and takes
fewer fragments. A plain message is a JSON object and starts with `{`, so the
decoders tell the two apart and accept either, in both directions; inflating
is capped at 32 MiB.

### Session-list truthfulness

- Absence from `sessions[]` NEVER deletes on the phone — it marks `stale`.
- Removal happens only via `removedSessions[]` tombstones (or a user delete).
  The heartbeat every present client shares carries the tombstones of the
  last day; a heartbeat a client asked for (coming back, or
  `refresh-sessions`) carries every one kept: the last 100, for 30 days.
- A clean bridge shutdown publishes the full list with every session
  `state: 'offline'` and `machineOffline: true` — never an empty list.

---

## Part 2 — the driver protocol

The bridge (Rust) runs every agent SDK in one Node process, the **agent host**
(`packages/agent-host`), and talks to it over its stdin/stdout. Its stderr is
log output. The split is what keeps the bridge agent-neutral:

- a **driver** (one per agent, inside the host) owns everything specific to
  its agent — starting it, translating its events into transcript entries,
  what its modes mean, its permission policy (which tool calls ask the user),
  how credentials and provider profiles reach it, detecting a lost
  conversation;
- the **bridge** owns everything the phone sees — sessions and restarts,
  seqs and transcripts, cards and their timeouts, persistence.

### Framing

One JSON object per line (at most 16 MB): `{"v":1, "id"?:string, "kind":…,
"payload"?:…}`. Kinds are kebab-case and payload fields camelCase; enum
values are each enum's own (`crates/agent-protocol` and the generated types
are the spelling). Requests carry an `id`; every request gets exactly one reply with
that `id` — its typed reply or `error {message}`. Notifications have no `id`.
The bridge's ids are `b1, b2, …`; the host's are `h1, h2, …`.

### Bridge → host

| Request | Reply |
|---|---|
| `initialize {bridgeVersion}` | `initialized {hostVersion, agents: AgentInfo[]}` |
| `start-session {sessionId, agent, cwd, mode?, effort?, model?, persona?, resume?, fork?, credentials, env, provider?}` | `ack` once starting (progress follows as events), or `error`. `fork {from, text, occurrence}` (agents with `supports.fork`, never with `resume`): start on a copy of conversation `from` that ends before the user message typed as `text` — the `occurrence`-th of the messages that match (0 = first); a message matches when, trimmed, it is `text` or `text` followed by the bridge's own request after a blank line (`src/sdk/fork.ts`). The copy's id comes back in `info.nativeSessionId`; a prompt the driver cannot find ends the session with an `error`, never `resumeLost` |
| `end-session {sessionId}` | `ack`; no `ended` follows |
| `delete-conversation {sessionId, agent, cwd, conversationId}` | `ack` once the agent's own record of a deleted session's conversation is gone (also when there was none), after `sessionId` finished ending; or `error` |
| `prompt {sessionId, text}` | `ack` |
| `interrupt {sessionId}` | `ack` |
| `stop-task {sessionId, taskId}` | `ack` once asked (the task's next `background_task` entry says it stopped), or `error` |
| `revert-session {sessionId, text, occurrence}` | `reverted {files?}` once the agent restored the files its edits changed since the prompt (named as a fork's, `src/sdk/fork.ts`) and cut its conversation before it, or `error` when nothing was reverted. Only while the turn is idle (agents with `supports.revert`); a new conversation id comes back in `info.nativeSessionId` |
| `set-option {sessionId, option, value}` | `ack` when applied, else `error` |
| `list-models {agent}` | `models {models, defaultModel?}` |
| `get-usage {sessionId}` | `usage {usage?}`: plan limits, the session's cost, and `context?` — what fills its window (`usedTokens`, `windowTokens`, `categories[{name, tokens, kind: used\|free\|buffer\|deferred}]`, `groups[{name, tokens, items[{name, tokens}]}]`) when the agent can say |
| `list-commands {sessionId}` | `commands {commands}` |
| `list-personas {agent, sessionId?}` | `personas {personas}`: the session's, or without one the machine-wide ones |
| `list-plugins {agent, available?}` | `plugins {installed, marketplaces?, suggestedMarketplace?, toggles, installHint?, installNote?, available?}`: an agent without marketplaces may write `installHint` (what `install` takes, as the form's placeholder) and `installNote` (one sentence on where an install comes from and how a change reaches sessions) |
| `plugin-action {agent, action, target}` | `plugins {…}` once done (`available?` after a marketplace change, `installHint?`/`installNote?` as on `list-plugins`, `message?` saying what was done), or `error` with the agent's reason |
| `list-mcp {agent}` | `mcp-servers {servers, toggles}` |
| `mcp-action {agent, action, servers?, names?}` | `mcp-servers {…}` once done, or `error` with the agent's reason |
| `session-mcp {sessionId}` | `session-mcp {servers, toggles, projectWide}` |
| `session-mcp-toggle {sessionId, name, enabled}` | `session-mcp {…}` once done, or `error` |
| `list-permission-rules {agent}` | `permission-rules {rules}`: every project's |
| `remove-permission-rules {agent, ids}` | `permission-rules {rules}` after, or `error` with the agent's reason |
| `list-accounts {agent, all?}` | `accounts {accounts}`: the connected ones, or every one with `all` |
| `account-action {agent, account, change}` | `accounts {accounts}` (the connected ones) after `key`, `activate`, `remove`; `account-sign-in {status, attemptId, attempt?, error?}` after `sign-in`, `finish`, `cancel`; or `error` with the agent's reason. A sign-in that started ends with an `account-sign-in-ended {agent, account, attemptId, status, error?}` notification |
| `check-credential {agent, credential, value}` | `credential-checked {valid?}` |
| `check-provider {agent, provider, model}` | `credential-checked {valid?}`: a provider profile's token, checked on the API `agent` speaks |
| `list-provider-models {agent, baseUrl, authToken}` | `provider-models {models}` (never empty; each `{id, label?, provider?, contextWindow?}`), read the way `agent` signs in; or `error` with the reason there is none |
| `install-agent {agent}` | `ack` at once; the install's progress follows as `agent-changed`; or `error` |
| `remove-agent {agent}` | `ack` once removed — after `agent-changed` and the agent's sessions' `ended` — or `error` (e.g. an agent the machine has of its own) |
| `set-providers {agent, providers}` | `providers-set {refused: [{id, reason}]}` once an agent with `supports.providerModels` offers these profiles' models (all of its profiles, oldest saved first, sent after `initialize` and on every change) — all but the refused ones, which it cannot add (a name one of its own providers, or an earlier profile, has); or `error` |

`AgentInfo` is the catalog entry minus credential status (the bridge adds
that) and `styleHash` (the bridge hashes the `style` it carries), plus
`credentials[].envVar` and `unavailableReason`. The host
reports a change to one with the notification `agent-changed {agent:
AgentInfo}` (an install starting, finishing or failing, a removal, or the
agent's `version` read after it became ready — the read may spawn the
agent's binary, so `initialize` does not wait for it); the
bridge replaces that entry, and once the agent is no longer installing
starts the sessions that waited on it — but not again for a change that
only adds the `version`.

### Host → bridge

Session events are notifications: `session-event {sessionId, event}` with
`event.type`:

| Event | Meaning |
|---|---|
| `ready` | The agent accepts prompts (once per `start-session`). |
| `info` | Changed facts only: `nativeSessionId` (the resume target), `model`, `mode`, `persona` (the one it runs as, chosen or fallen back to), `title` (the agent named the session; wins over the bridge's title from the first message and the session-meta topic), `contextWindow`, `contextPercentage`. |
| `entries` | Transcript entries, in order (the bridge assigns seqs). |
| `turn` | `running` / `idle`. |
| `ended` | The session is gone: no `error` = a normal end; `resumeLost` = the conversation to resume no longer exists. The host forgets the session. |

Requests the host makes (the bridge answers each exactly once):

| Request | Reply |
|---|---|
| `request-permission {sessionId, requestId, toolName, kind, title, …, options, reason?, hook?, hookPlugin?}` | `permission-outcome {outcome: selected {optionId} \| cancelled {reason}}` |
| `ask-question {sessionId, requestId, questions}` | `question-outcome {outcome: answered {answers} \| cancelled {reason}}` |
| `request-plan-approval {sessionId, requestId, options, revise?}` | `plan-outcome {outcome: selected {optionId, feedback?} \| cancelled {reason}}` (`feedback` only with `revise`) |

`answers` holds one reply per question, in order: `{type: "selected",
labels}` for the options chosen (in the order the question offers them), or
`{type: "text", text}` for what the user typed instead. A `cancelled` outcome
means nobody chose: the card timed out, the user interrupted, or the session
is ending.

### Supervision

The bridge restarts a host that exits, with a backoff. Every session that was
running is treated as crashed (its cards are cancelled, a restart notice is
written) and is started again, resuming its conversation, once the new host
answers `initialize`. Input sent meanwhile is queued and delivered after the
restart.

### Adding an agent

1. Write a driver in `packages/agent-host/src/drivers/<agent>/` implementing
   `Driver` (`src/sdk/driver.ts`): `info()` advertises the agent (modes,
   efforts, `supports`, credentials, and its `style` — the look of its own
   terminal UI, kept in the folder's `style.ts`, each value taken from the
   agent's own source; check that Android draws each glyph as text, not as
   an emoji); `version()`, when it can tell, the agent's release (read once,
   in the background; the catalog carries it, so no session announces it);
   `startSession()` returns a
   `DriverSession` and reports through the `SessionContext` it is handed —
   `emit()` session events, `requestPermission()` / `askQuestion()` /
   `requestPlanApproval()` when the user must decide.
2. Translate the agent's own events into typed `OutputEntry` values in the
   driver — nothing agent-specific may reach the bridge.
   For provider profiles, say in `supports` how the agent uses one
   (`providers`: bound to a session through `StartSession.provider`;
   `providerModels`: added to its models through `setProviders()`), and
   implement `listProviderModels()` and `checkProvider()` with the API the
   agent speaks to an endpoint (`src/sdk/providerApi.ts`). An agent that can
   copy a conversation up to a message sets `supports.fork` and starts a
   session with `StartSession.fork` on such a copy, finding the prompt with
   `findForkPrompt` (`src/sdk/fork.ts`); each driver's own notes say how its
   agent copies one. One that can take a conversation back in place, with
   the files its edits changed, sets `supports.revert` (and
   `supports.revertShell` when shell commands' changes come back too) and
   implements `DriverSession.revert`.
3. Export a `DriverModule` (`src/sdk/module.ts`) from the folder's
   `module.ts`: the agent's id, how its driver is built from the
   environment, and its runtime (what the machine already has, and how to
   install the pinned one), and the `settings` it takes from the bridge
   config's `agents.<id>` object, each by the environment variable the
   driver reads (the host sets the variable from the file unless the
   environment already does). Add it to the list in `src/host/modules.ts`;
   it is enabled through `CODEDECK_AGENT_HOST_DRIVERS`.
   The host ships five: `drivers/opencode/`, `drivers/claude/`,
   `drivers/deepseek/`, `drivers/qwen/` (those two over the shared `acp/`
   machinery, which is what an ACP agent's driver reuses) and `drivers/pi/`
   (Pi's own RPC mode, with the CodeDeck Pi extension the driver writes
   for the permission gate and the tools Pi lacks — bundled from
   `drivers/pi/extension/`).
4. Test it beside the driver, in `src/drivers/<agent>/__tests__/`, like
   `drivers/claude/__tests__/claudeDriver.test.ts` and
   `drivers/opencode/__tests__/opencodeDriver.test.ts` do, with the
   recording `SessionContext` in `src/sdk/__tests__/context.ts`. Everything
   the driver owns — its permission policy included — lives in that folder
   too. A driver imports only `src/sdk/`, `src/install/`, `src/generated/`
   and its own folder; `src/host/__tests__/layout.test.ts` enforces it.

The bridge and the phone need no change: the new agent appears in the
catalog, and its entries render through the typed vocabulary above. Only a
genuinely new *kind* of interaction needs a protocol change — in
`crates/protocol` (phone wire) or `crates/agent-protocol` (driver protocol),
then regenerate the host's types with
`cargo test -p agent-protocol --test gen_ts_bindings -- --ignored`.
