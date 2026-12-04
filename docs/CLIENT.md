# The phone client

The phone side of CodeDeck+ is a native Android app (`apps/android`, Kotlin +
Jetpack Compose) on top of a Rust core. The UI renders and collects input;
everything else — the wire protocol, encryption, the relay connection,
transcript sync, pairing, notification decisions, persistence — lives in Rust
and is shared by any future client.

## Layers

| Layer | What it holds | Rule |
|---|---|---|
| `crates/protocol` | the phone wire: messages, total codec, kinds, ranges, chunking, NIP-44/NIP-42 | depends on nothing internal; shared with the bridge |
| `crates/nostr-transport` | relay WebSocket + SOCKS5 driver, NIP-42 `AUTH`, publish verdicts | shared with the bridge |
| `crates/client-core` | reducers and stores as pure state machines: connection FSM, machines/sessions merge, outbox, pairing, transcript sync, settings, UI state, notification decisions, presentation (`display_entries`) | **no tokio, no sockets, no I/O**; clock and entropy injected; deterministic tests |
| `crates/client-runtime` | the async host: one tokio event loop composing the core's stores with the transport, the subscription client, timers and the platform ports — the `Core` handle | bindings attach here, never to `client-core` |
| `crates/client-ffi` | the UniFFI surface over `Core`, compiled to the `.so` the app loads | the only crate that knows UniFFI |
| `apps/android` | Compose UI, the foreground service, platform ports (SQLite, notifications, HTTP) | no protocol knowledge |

## The `Core` surface

`client_runtime::Core` is a cheap, cloneable handle; every call is a message to
its event loop.

- **`dispatch(Intent)`** — one closed enum, one variant per user action
  (send input, answer a card, create a session, pair, change a setting, …).
- **`*_view()`** — plain-data read projections: connection, machines, outbox,
  pairing, settings, pending sessions, quick prompts, UI state, transcript
  rows, and the inbox. A consumer reads only the slices it paints; the
  inbox is built from two (the machines and the UI state's unread set), so
  it is re-read when either changes.
- **`CoreEvent`** (via `CoreObserver::on_event`) — a small semantic stream:
  `StateChanged { slice }` (re-read that view), `TranscriptAppended`,
  `OutboxSettled`, `PairingSettled`, `ActionFailed`, `FolderAck`, `Ping`. No
  UI strings: the app writes the copy.
- **Ports** the host supplies: `Kv` and `TranscriptStore` (SQLite on Android),
  `Notifier`, `HttpFetch` (Blossom uploads of attachments), a clock and an entropy
  source.

`client-ffi` re-exposes this to Kotlin. `CoreEvent` and the view types cross
as the real Rust types; `Intent` crosses as a hand-mapped `UniffiIntent` (a
UniFFI enum derive is all-or-nothing, and several `Intent` payloads are wire
types). The Kotlin bindings under `apps/android/app/src/main/java/uniffi/`
are generated — never hand-edit them; `./codedeck regen bindings`
regenerates them and CI fails on drift.

## The Android app

- `core/CoreHost.kt` owns the generated `Core`, turns its callbacks into
  `StateFlow`s, and re-reads a view when its slice changes.
- `platform/StayConnectedService.kt` is the foreground service that keeps the
  core (and the relay connection) alive while the app is in the background;
  its notification summarizes machines, sessions and relays.
- `platform/` also holds the SQLite-backed ports, the notifier (one channel
  per attention class; a tap opens the session, and a session's
  notifications clear once it is in view — opened, or the app brought back
  onto it — or deleted for good) and the Blossom HTTP client.
- `ui/` is the Compose UI: the welcome (login) screen, the sessions list
  (home), the session screen and its transcript rows, pairing (QR scan),
  new session, settings (a hub with a page per machine and per phone
  setting), and the log viewer. `ui/components/` holds the shared kit the
  screens are built from (page frame, grouped rows, buttons, fields, the
  app's own icons).

**The inbox.** The home page lists each machine's sessions under it. Above
them, one toggle per bucket that holds a session — *Needs you* (waiting on a
permission or a question), *Working* (a turn runs), *Done* (stopped with
output not seen yet) — lists that bucket's sessions from every machine in
one list, newest first. The core sorts the sessions
(`client_core::presentation::inbox`), and every card's end mark reads the
same bucket. A session's state counts only while its listing is current: a
stale or offline listing, a machine that said it is going away or whose last
heartbeat is over 90 s old (the span the machine header calls "Online"), or a
bridge on another protocol version leaves only its unread output, under
*Done*. Since heartbeats age without an event, the home page re-reads the
inbox on its presence tick.

Pairing is a QR scan of the bridge's `codedeck://pair?…` URL (see
[`PROTOCOL.md`](PROTOCOL.md#pairing)), or, by hand, the bridge's npub, token
and relays.

**Per-machine settings.** The phone has no relays of its own. Each paired
machine keeps the relays it is reached over — the ones its pairing link and
pair-ack named, editable on the machine's settings page — and the transport
dials the union of them (plus a pairing candidate's). A command is published
only to its machine's relays. A phone with nothing paired dials nothing. The
defaults a new session starts with (the agent, and per agent its mode,
effort, model and persona) are kept per machine too; everything else in Settings
(appearance, notifications, stay connected, Orbot, quick prompts, uploads)
is the phone's own, with the log viewer and the account last.

**Login.** A fresh install opens on a welcome screen, and the core does not
start until the user picks how the identity is held: a NIP-55 signer app
(the app asks it for the public key and, up front, permission to sign
kinds 4515, 22242 and 24242 and to NIP-44 encrypt/decrypt), a key created
on the phone, or an imported `nsec`. A key on the phone is stored
encrypted with an Android Keystore-backed key (`KeyVault`), and so are the
session keys; neither is ever in the app's database. With a signer app,
each request first goes to its content provider, which answers in the
background once the user let it remember the permission; otherwise the
signer's own activity asks the user (while the app is in the background, a
notification says a request is waiting).

**Keys.** The core reaches the identity only through a signer port
(`IdentitySigner`; over the FFI, `UniffiIdentitySigner`, which Kotlin can
implement for an external NIP-55 signer). The identity signs every event the
phone publishes — commands, grants, relay NIP-42 AUTH, Blossom upload auth —
so a relay or image server allowlist only ever needs that one pubkey. Each
install also holds a local session key, granted to every bridge that
advertises `session-keys` or has not been heard from yet (with the
pair-request; for any other bridge with no key of this install, before
anything else is sent to it — a restored or fresh install, a bridge that
lost the key; at most every 10 minutes while unconfirmed). A key lives 30
days (less an hour, for a phone clock running ahead); with 10 days left a
fresh one replaces it and is granted to
every bridge, and the previous key is kept only until each bridge confirms
the new one. Once a bridge confirms a key (a message it encrypted to it),
payloads both ways use that key.

**Grant first** (`runtime/grant.rs`). Until a bridge confirms, nothing else
goes to it, nor is read from it, with the identity: commands wait (a
waiting `refresh-sessions` is dropped, since a bridge answers a grant with
its heartbeat); a copy the bridge wrote to the identity before the grant is
skipped unread, and one written since is held and dropped once the key is
confirmed — its heartbeat, session changes and cards come anew under the
key, the transcript by sync. A bridge holding this install's key that
writes to the identity has lost it and is granted again at once. Only if a
bridge does not confirm within 20 s of the grant reaching a relay does what
waited go on through the signer. So a start, a restore or a pairing costs
the signer one encrypt and one signature per machine and no decrypt,
however many sessions the machine holds; without this, the refresh, each
heartbeat fragment and every chunk of every session's sync was a signer
request (a NIP-55 signer prompts, then refuses past its rate). The core
keeps the keys through a `SessionKeyStore` port (the Keystore on Android).
See [`PROTOCOL.md`](PROTOCOL.md#session-keys).

**Several clients.** One identity may run on any number of devices; a
bridge knows each by its session key and sends each its own copy, tagged
for it. The core subscribes only to its own copies (the recipient tags of
its keys and of its identity) and drops any other before decrypting, so
another device's traffic never reaches the signer. A bridge sends the
shared updates only to clients present: any command keeps this one present,
the core sends `presence` after ten quiet minutes, and `presence {away}`
when it stops (waiting at most 2 s for it to go out). Each `presence` also
says which session this client shows live text for (see Live text below).
See [`PROTOCOL.md`](PROTOCOL.md#clients-and-copies).

Unprompted by the user, the core asks the identity to sign only: one
`refresh-sessions` per machine on each (re)connect (a grant instead, for a
machine waiting on one); the `sync-request`s for
sessions with gaps and their `sync-ack`s (held 500 ms, so a sync's chunks
cost one ack per window rather than one each); one NIP-42 `AUTH` per relay
connection that challenges; a `presence` per machine after ten quiet
minutes, and an `away` when it stops; a `close-session` again, at most every
five minutes, for a session the user deleted that its bridge still lists;
and a grant, rarely. Everything else it signs — commands, Blossom upload
auth — follows a user action.

**Deleting a session.** A delete hides the session at once and can be undone
for 4 s; then (or as the app goes to the background) the `close-session`
goes out. The session stays hidden while its bridge still lists it, and the
close is sent again while it does, until the bridge acknowledges it: one
sent while offline, or one the bridge did not fetch within the relays' hour,
is not lost. It stays hidden for two hours after the bridge stops listing
it, counted in that bridge's heartbeats as well as by the clock, so a
bridge offline for a day does not bring it back. A session gone — deleted
here, on another device (a tombstone in the heartbeat), or with its
machine — takes with it its unread dot, its answered cards, its unsent
messages, its stored transcript and any notification it posted.

**Config backup.** Opt-in, in Settings → Backup, and offered once right
after logging in with an existing key. It holds what the identity's devices
share to reach their machines — each paired machine's relays, label, direct
endpoints and new-session defaults — and the quick prompts, as one NIP-78
event (kind 30078) on a relay the user picks. A bridge trusts an identity,
not a device, so these are all another device needs. Nothing about one
device goes in: not its settings, not its session keys (a restored or added
device makes its own and is its own client of each bridge). The content is
NIP-44 encrypted to the identity itself, through the signer, so a NIP-55
login works too; the `d` tag is a hash of the identity and an app-private
context, so it names neither the app nor what it holds. What a bridge sends
again in its heartbeat (sessions, agents, models, credentials) is left out.

Every device of the identity that backs up to the same relay keeps in step
(`client_core::stores::backup`): while the core runs it follows the backup
on the relay, merges each version another device saves at once, and saves
when it holds anything newer. Each machine carries when its shared fields
last changed and a removed machine leaves a tombstone (kept 30 days); per
machine the newest wins, a tie going to the backup's side, so a machine
paired, edited or removed on one device is on all of them, and pairing it
again later brings it back. The quick prompts go as one list, the newest
wins. What a device had before it first joined counts as older than what
the backup holds. Stamps come from each device's clock, but an edit is
stamped after the newest stamp the device has seen, so an edit made after
seeing another device's change wins over it whatever the clocks say. A save
follows 30 s after the last change worth backing up (a merge that leaves
this device newer included), and only when the content changed; "Back up
now" forces one. Nothing is saved before the relay said what it holds,
while a version is being opened, or over a version that could not be
opened. A relay that does not answer within 20 s, or ends the
subscription, shows as a failure; the subscription is made again, waiting
longer each time. Turning backup off on a device leaves the others going;
deleting it sends a NIP-09 deletion and then an empty version at the same
address, which replaces the backup even on a relay that ignores NIP-09: a
device that took part before it turns backup off when it sees it, and one
joining later finds no backup. The backup relay gets the backup's
subscription and nothing else, and the bridges' relays never get it (each
subscription goes to its own relays only); the Tor and AUTH rules of every
relay apply to it. A login kept on the phone can show and copy its `nsec`
(Settings → Account), the one thing a backup cannot hold.

**Orbot.** A settings toggle routes the relay connections *and* Blossom
traffic through Orbot's SOCKS5 proxy (`127.0.0.1:9050`); DNS resolves at the
proxy, so `.onion` relays and Blossom servers work. The app does not launch
or manage Orbot, and the toggle is fully applied on the next app start (while
running it affects new connections only). Cleartext `ws://` and `http://` are
refused except to `.onion` hosts (and `ws://` to loopback, for tests).

The release APK is signed and built for aarch64; `minSdk` is 26 (the JNA
runtime the UniFFI bindings use needs it).

## Transport behaviour

These are the rules the connection code keeps; the subscription filters
themselves are in [`PROTOCOL.md`](PROTOCOL.md#traffic-class-subscription-rules).

- The transport is hand-rolled on `tokio-tungstenite` + `tokio-socks`, not a
  relay-pool library: a pool brings its own idle timeouts and reconnects, and
  collapses the publish outcomes below.
- Each relay is redialled on its own when its socket fails: 2 s doubling to
  5 min, jittered, restarting from 2 s after a connection that lasted a
  minute. A subscription reports one close only when it is dead on every
  relay; the connection FSM then owns the backoff — 2 s → 30 s with up to
  25% jitter, 8 s → 60 s over Tor — and dials every relay at once. Going
  back online reconnects at once. A relay that comes back gets every open
  subscription's REQ again.
- A publish waits, within its budget, for one of its relays to come up
  when none is yet (a relay a pairing just added is still connecting when
  the pair-request goes out); it is unreachable only when none does.
- A REQ or event a relay refuses with `auth-required:` is re-sent once that
  relay has accepted the NIP-42 AUTH; if it refuses the AUTH, or asks again
  after accepting it, the subscription is dead there and the publish
  rejected there.
- Each event is verified once per subscription: the copies other relays send
  are dropped before their signature is checked.
- Liveness: every relay is pinged together, every 30 s in the foreground
  and 150 s in the background; a socket silent for two missed pings (75 s /
  315 s) is dropped. "Stay connected" holds no permanent wake lock: the
  device sleeps, incoming relay traffic wakes it, and an inexact alarm every
  60 s (stretched by deep Doze) runs `Core::keepalive` under a wake lock of
  at most 15 s — it pings every relay, drops those silent for 10 s, and brings
  a stalled reconnect forward (the core's timers count awake time only). If every
  paired machine's heartbeat is older than 150 s (240 s over Tor) while
  "connected", the subscriptions are torn down and reopened.
- The machines store and the stored-event cursor are written at most every
  2 s (heartbeats, usage and every stored event change them) and at once
  when the app is backgrounded or stopped; the other stores are written as
  they change.
- A publish settles as `accepted`, `unconfirmed` (written, no `OK` in time —
  not a failure), `rejected` or `unreachable`; only `unreachable` retries, and
  it retries the same signed event.
- An epoch guard drops callbacks from a superseded connection, so a deliberate
  teardown never surfaces as a close.
- `WsTransport` is single-threaded (`!Send` callbacks): the core runs on a
  current-thread runtime inside a `LocalSet` on its own thread.
- `wss://` uses rustls (webpki roots), so the core cross-compiles for Android
  without OpenSSL.

### Live text

A reply the agent is still writing arrives as `partial` pieces (see
[`PROTOCOL.md`](PROTOCOL.md#transcript-entries)), and only for the session
this client says it watches: the core sends a `presence` naming the session
on screen while the app is visible and nothing otherwise, so a backgrounded
app and every session not on screen cost the bridge nothing per piece. A
change is coalesced over 300 ms, so flicking through sessions sends one. The
core keeps one live row per part (`stores::live_text`, in memory only) and
tells the host about the session on screen, with the app visible, through
`CoreEvent::LiveText`, which carries the row's whole text: the transcript is
not re-read for it. A session opened mid-reply shows the reply whole at
once: the bridge catches the client up on each live part with one piece from
offset 0, which the store takes as replacing the row. A row
goes when its entry lands, or when the heartbeat says the session stopped
running (an error or an interrupt ends a turn without `turn_complete`). The
screen types each row out at about thirty frames a second, at the pace that
catches up with what arrived in about a quarter second, and the list follows
a growing row at once rather than easing after it. The Android
screen draws each live row as an agent message after the transcript's rows
and hides it as soon as an entry naming its `part` is in the list, so the
row and its entry never show together and nothing moves when one replaces
the other.

Tool steps carry their time (`presentation::timing`), computed from the
timestamps every entry already has: a call from its entry to its result's,
a tool group from its first step to its last result, each less the time a
card (permission, plan, question) waited on the user until its `resolved`
entry. No entry ties a card to its call, so a wait counts against a call
only when the call holds it whole, and against a group only while none of
its calls was running. A call still running, a group holding one, a call that started a
background task and an unreadable timestamp have none. The Android row
shows the group's time after its summary only while both fit, and nothing
under a second — steps an agent replays from its history share one moment.

Scrolled away from the bottom, the transcript shows two pills: **↓ Latest**
(or the count of entries that arrived meanwhile) and **Prompts**, a sheet of
every prompt the user sent, oldest first, opened on the one being read; a tap
puts that prompt at the top of the list. The pills are absent at the bottom,
where the list follows new output, so they take no room there. The
navigator is the phone's own: it works from the rows already on screen and
sends nothing.

**Fork from a prompt.** In the Prompts sheet each prompt already in the
transcript carries a fork action: `fork-session` asks the machine for a new
session holding the conversation before that prompt (the agent's own copy
of it, and the transcript up to there). The app goes back to the sessions
list, where the fork's card waits as a new session's does, and opens it
once ready with the prompt back in the composer, to be edited and sent.
Every prompt can be forked when the agent copies conversations
(`supportsFork`), otherwise only the first, which needs no copy (a fresh
start with the same settings); while the turn runs none can, and the sheet
says so. The working tree is not copied: both sessions work in the same
directory. The sheet is the one place for it, since a long press on a
message selects its text. The page offers the same under each prompt
("Fork from here", `web/transcript.js`).

**Revert to a prompt.** Beside the fork, a prompt carries a revert action
where the agent can revert (`supportsRevert`): `revert-session` takes the
session back, in place, to before that prompt — the agent restores the
files its edits changed since and cuts its conversation there. It asks
first; where the agent restores only its own edits (no
`supportsRevertShell`) the confirmation says changes made by shell
commands stay. The prompt comes back to the composer at once, "Reverting…"
stands above it until `revert-ack`, and a refusal says why there until
dismissed (`ui/session/RevertStatus.kt`). What a revert took back is one
quiet row, "Reverted 2 prompts · 3 files restored", that unfolds on its
rows, dimmed (`DisplayEntry::Reverted`, built by client-core from the
`revert` entry, `ui/transcript/rows/RevertedRow.kt`); its prompts leave the
sheet. None is offered while the turn runs or a revert is on its way. The
page offers "Revert to here" under each prompt and folds the same way
(`revert.js`).

While a session waits on the user, the **approval dock** takes the
composer's place (`ui/session/ApprovalDock.kt`): the card it waits on, with
what it is about and every choice, while the card in the transcript shows
what it asks and "Answer below". A permission's one-time choices sit on the
right, Allow the primary; its standing ones ("always") sit apart on the
left, quiet, so a slip never grants a rule. A question and a plan answer
through their cards' own controls. Allow takes Send's place, so a tap in
the first half second after a card docks does nothing: a thumb already on
its way to Send never grants a command. The dock grows to under half the window
and scrolls inside past that. Which card docks: the core's pending
permission always — one inside a sub-agent's steps is out of sight, and an
unseen card deadlocks the session; a question only while the session waits
on one, at the newest ask's next unanswered question; a plan only while it
waits on an approval; the later of two open cards. "Write instead" (not on
a question, whose composer already sends its words as the answer) hands the
place back to the composer for that one card, with a line over it that
brings the dock back; the next card docks on its own. Nothing is sent to
choose a card: it comes from the entries the phone already has.

**Steer or queue.** While a turn runs and something is typed, Send reaches
that turn (the agent reads it at its next step) and a quiet **Queue** beside
it holds the message on the bridge until the turn ends
([`PROTOCOL.md`](PROTOCOL.md#input)). For an agent without `supports.steer`,
Send queues by itself: that agent would only read the message after the
turn anyway, and queued the user can see it and take it back. What the
bridge holds shows right above the controls (`ui/session/QueuedStrip.kt`),
each message's start with send-now and remove — "Queued" while a turn will
release them, "Held" when none runs (a stop or a restart left them, and
they go after the user's next message). The strip reads the session's
listing; nothing is asked for it. A queued send keeps its outbox item, and
a retry is queued again; once acknowledged the item leaves the
transcript's foot, where its entry appears only when it goes. The web page
does the same (`web/sessions.js`, `drawQueued`).

### Agent styles

The core caches agents' styles by hash (`stores::agent_styles`, persisted
under its own key and written only when it changes, not with the session
lists; it stays out of the config backup). When the session on screen runs
an agent whose catalog names a style the cache lacks — on opening the
session, or at a heartbeat while it is open — it sends one
`agent-style-request`; a request in flight is not repeated, and a reply is
kept only if the style hashes to the name it came under. When one arrives,
styles no paired bridge names any more are dropped. The FFI hands each
agent its cached style ready to draw: colours as ARGB (a bad value is no
colour), a bouncing spinner as the frame sequence it plays.

The Android session screen turns the session agent's style into an
`AgentLook` (`ui/components/AgentLook.kt`) — every knob falling back to the
app's own look — and provides it to the rows below it. `ThinkingGlyph`
plays the agent's spinner in its accent; the working line says one of its
working words per turn; a tool group leads with the glyph of its calls'
kind; the user's message takes the agent's shape; an empty session shows
the wordmark, drawn as quarter-cell blocks on a canvas (a phone's fonts
draw block elements at widths of their own, which pulls a logo apart). A
session whose transcript holds only status lines still counts as empty —
every driver opens a new conversation with its name and version before
anyone writes — and shows those lines centred under the wordmark. The
mode the session runs in sits beside the send button, in the mode's colour.
With `workingCounter` the working line adds `(12s · ↓ 1.2k tokens)`, as
Claude Code's spinner does and on the same terms: the seconds since the
session's `turnStartedAt`, the tokens estimated as the characters the agent
wrote since the user's last message over four, and nothing until the turn
has run more than five seconds with some reply. With `resultMark`, a tool
group of one finished call adds a line under it after the mark, saying what
the call came to (the lines a read returned, what a search found, what an
edit changed, a command's first line of output).

### Terminal

A terminal is a real shell on the bridge's machine, drawn by the app's
emulator (`docs/TERMINAL.md` is the design). The core keeps its state and
paces its input; the app draws and collects keys.

**State** (`stores::terminals`, never persisted). Each machine's heartbeat
lists the terminals that belong to this identity — the only way a second
phone, or this one after a restart, learns one exists. On top of that sits
**the attached terminal**, at most one, the one on screen: the bridge's
`term` (absent while an open is pending, which the phone's own `openId`
names), whether this device is the writer, the next output byte offset
expected, the last refusal (its reason, and the device the bridge refused
with the name that device was ever seen under) and the reason it ended. A
device is named by `protocol::recipients::device_id` of the first session
key this install ever made, which the session-key ring now keeps so the
heartbeat's `writer` and every `terminal-event`'s `device` can be read as
"us" or "another phone".

**Presence.** `watchingTerminal` is set, per machine, while a terminal of
that machine is on screen and the app is visible — the same rule `watching`
follows for live text, and what makes the bridge send output only to the
devices showing it. Detaching (or backgrounding the app) clears it. A
terminal costs a backgrounded phone nothing.

**Input.** Typing is not sent per keystroke. On the normal screen printable
bytes wait and go in one event when a key a program could act on is pressed
(Enter, Tab, Esc, an arrow or any escape sequence, Backspace/Delete, any
Ctrl chord, an Alt prefix), when typing pauses (150 ms over the direct link,
400 ms over relays), or past 256 bytes; a paste is always one event. On the
alternate screen — vim, htop, less — every key is a command, so there is no
prediction and bytes go after at most 20 ms / 60 ms, coalescing a held key's
repeats. Over relays a terminal sends at most 5 input events a second; the
rest stays buffered and merges into the next. The bytes still waiting are in
the view, for the app's predicted echo (dimmed, at the cursor, replaced by
the real output). The core arms its own timer for the flush — a change of
transport is picked up on the next keystroke, not by a re-armed window.

**Seq.** One counter per (machine, term), from 1, +1 per input event. The
last 256 events (at most 1 MiB) are kept; a `terminal-input-from {term,
seq}` resends from `seq` if it is still held, and otherwise the count simply
continues from the number the bridge named — which is also how a takeover
tells this device where to resume. Nothing older than what is held can be
resent.

**Output.** `terminal-output {term, offset, data}` is base64-decoded in the
core and handed to the app as its own event,
`CoreEvent::TerminalOutput { machine, term, offset, bytes }` — never through
a view, since a shell can write megabytes a second and a view snapshot per
frame would slow every other slice down. A frame at the expected offset is
passed on and the offset advances. A frame beyond it means one was lost: the
core asks for `terminal-replay` from the expected offset **once per gap** and
drops live frames until the replay arrives. The answer is marked `replay`;
it may start past the offset asked for (the bridge keeps only the last 256
KiB), and the core takes it from there instead of asking again. An attach
asks from 0 the same way. A frame that starts before the
expected offset is trimmed to the part not yet drawn, or dropped when it is
entirely behind.

**What the app gets.** `UiView.terminals` (`UniffiUiView.terminals`) is the
low-frequency half: every machine's list, and the attached terminal's term,
writer flag, size, expected offset, waiting bytes, refusal and end. The
intents are `OpenTerminal`, `AttachTerminal`, `DetachTerminal`,
`TerminalInput`, `TerminalPaste`, `ResizeTerminal`, `TakeOverTerminal` and
`CloseTerminal`; `OpenTerminal` is ignored unless the machine's heartbeat
advertises the `terminal` capability. `terminal-input` is the one phone
command that does not ride `COMMAND_KIND`: keystrokes ride `LIVE_KIND` and
are never stored on a relay.

### Direct link

A bridge can also be reached without the relays (the wire is in
[`PROTOCOL.md`](PROTOCOL.md#direct-link), the bridge's side in
[`BRIDGE.md`](BRIDGE.md#direct-link)). Pairing always goes over Nostr; the
link is an extra path beside the relays, never a replacement.

- Where to dial comes from the bridge's heartbeat (`direct`: endpoints and
  the SHA-256 of its self-signed certificate), followed by any endpoints the
  user added for that machine in Settings (a VPN or MagicDNS name the bridge
  cannot know). Both live in the machines store.
- The core keeps one link per machine that has endpoints, while it runs. It
  tries them in order with the relay transport's backoff, and restarts the
  link when the endpoints, the pin or the Orbot proxy change.
- `wss://` endpoints are pinned to the advertised certificate (no CA, so
  private addresses and VPN names work); without a pin they are skipped.
  Cleartext `ws://` goes only to an onion service. Orbot does not apply to
  the direct link: it protects the phone from public relays, while a direct
  endpoint is the user's own bridge on their LAN or VPN, so it is dialled
  directly with Orbot on or off. `.onion` endpoints are the exception: only
  Tor reaches them, so they are dialled through Orbot and skipped without
  it. Falling back to the relays, the phone uses Orbot as usual.
- The HELLO is signed by the identity, like a relay's AUTH, and resumes from
  the newest event the link has seen (two minutes back on the first
  connection). Events that arrive go through the same dedup and ingest as a
  relay's, so a copy the relays also deliver is dropped.
- A command goes over the link while it is up and the bridge answers with an
  `OK` within 5 s; otherwise it is published to the relays as usual.
- The machines view reports the endpoint each link is up on; Settings shows
  it per machine.

### Web page sign-in

A machine's page has a "Web page" group: the `https://` address of the
bridge's web page on each of its `wss://` direct endpoints (onion and
plain `ws://` ones serve no page), and "Browsers"
(`screens/MachineWebPage.kt`, the wire in
[`PROTOCOL.md`](PROTOCOL.md#web-page-sign-in)). That page scans the
browser's QR in the app's own scanner, or takes the typed code, and
dispatches `WebSignIn`; the UI view's `webSignIn` (by machine) says whether
the code is on its way, signed in, or did not match, and the page says so
when no answer came in 15 s. A QR naming another machine is refused before
anything is sent. The QR has no deep link on purpose: a link opened
elsewhere must not sign a browser in without the user on this page. Closing
the page dispatches `ClearWebSignIn`, so a late answer is dropped. Under
the sign-in it lists the browsers signed in now (`RequestWebBrowsers` when
the page opens and again after a sign-in from it, never polled; the view's
`webBrowsers`), each signed out with `SignOutWebBrowser` after a
confirmation.

The same group lists the browsers already signed in to the page: opening it
dispatches `RequestWebBrowsers`, and the bridge's `web-browsers` answer fills
the UI view's `webBrowsers` (by machine). Ending one dispatches
`SignOutWebBrowser`, which drops the row at once and lets the bridge's fresh
list — the same message a request is answered with — confirm it.

A scanned or typed code is not sent at once: "Check the page" shows the
certificate fingerprint the machine's heartbeat pins (the summary's
`directCertSha256`, written as browsers' certificate viewers write it) beside
the code, and only "They match: sign in" sends it. The browser's warning is
the one place a page served by someone else shows itself
([`WEB-CLIENT.md`](WEB-CLIENT.md#sign-in)).

## Conventions

- A UniFFI error variant must not have a field named `message` (it collides
  with Kotlin's `Throwable.message`); use `detail` or `reason`.
- A type must not share its name with the enum variant that carries it (e.g.
  `ActionFailedKind`, not `ActionFailed`): the Kotlin codegen would resolve
  the field to the variant's own subclass.
- The wire's absent / `null` / value cases use `Tristate<T>`
  (`Keep` / `Clear` / `Set`).
- The `nostr` crate is used with minimal features (NIP-44, NIP-59, signing);
  its only heavy dependency is `secp256k1`.

## Build and test

```sh
./codedeck apk                           # debug APK into dist/ (Docker)
apps/android/scripts/build-apk-local.sh  # the same on Linux, no Docker
./codedeck gen-android-bindings          # after changing client-ffi's surface
cargo test -p client-core -p client-runtime -p client-ffi
```

In `apps/android`, `./gradlew testDebugUnitTest verifyPaparazziDebug` runs the
unit and screenshot tests (CI runs them, with the bindings drift check).
