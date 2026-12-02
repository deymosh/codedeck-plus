package com.codedeck.plus.core

import android.util.Log
import com.codedeck.plus.platform.CoreHttpFetch
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asSharedFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.conflate
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.filterIsInstance
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.onSubscription
import kotlinx.coroutines.flow.runningFold
import kotlinx.coroutines.launch
import uniffi.client_runtime.ActionFailedKind
import uniffi.client_runtime.ConnectionView
import uniffi.client_runtime.CoreEvent
import uniffi.client_runtime.SliceId
import uniffi.client_ffi.Core
import uniffi.client_ffi.CoreListener
import uniffi.client_ffi.UniffiIdentitySigner
import uniffi.client_ffi.UniffiInboxView
import uniffi.client_ffi.UniffiIntent
import uniffi.client_ffi.UniffiMachinesView
import uniffi.client_ffi.UniffiNotifier
import uniffi.client_ffi.UniffiOutboxView
import uniffi.client_ffi.UniffiPairingView
import uniffi.client_ffi.UniffiPendingSessionsView
import uniffi.client_ffi.UniffiQuickPromptsView
import uniffi.client_ffi.UniffiSessionKeyStore
import uniffi.client_ffi.UniffiSettingsView
import uniffi.client_ffi.UniffiTranscriptDelta
import uniffi.client_ffi.UniffiUiView

/** A reply the agent is still writing: its part's [key], its text so far,
 *  and [id], which orders and keys the row for as long as it lives. */
data class LiveReply(val key: String, val text: String, val id: Long)

/**
 * The Kotlin side of the core (the Tauri app's `TauriObserver` was its
 * counterpart there): owns the
 * generated `Core` object, implements the generated `CoreListener` callback
 * interface, and republishes each callback as a `StateFlow`/`Flow` a
 * Composable can collect. Nothing here understands the wire protocol, a
 * session, or a transcript — that is entirely `crates/client-runtime` and
 * `crates/client-ffi`'s job on the other side of the FFI boundary.
 *
 * `CoreListener`'s callbacks are plain (non-`suspend`) Kotlin functions
 * invoked from the core's own background thread — refreshing a `*View` needs
 * a `suspend` call back across the FFI boundary, so this class owns a small
 * `CoroutineScope` to launch those from a synchronous callback, the same
 * shape `MainActivity.kt`'s `MainViewModel` already uses `viewModelScope`
 * for.
 */
class CoreHost(
    identity: UniffiIdentitySigner,
    sessionKeys: UniffiSessionKeyStore?,
    notifier: UniffiNotifier,
    dbPath: String,
    proxy: String?,
    tor: Boolean,
    /** This phone's name for the bridge, built by the top-level `deviceLabel`
     *  function. Sent on every session-key grant, shown in the bridge's
     *  terminal allowlist and in a refusal to open a terminal. */
    deviceLabel: String,
) : CoreListener {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private val _connection = MutableStateFlow<ConnectionView?>(null)
    val connection: StateFlow<ConnectionView?> = _connection.asStateFlow()

    /**
     * Every `CoreEvent`, in order. Deliberately a `SharedFlow` and not a
     * `StateFlow`: a `StateFlow` drops a value `equals` to its current one
     * (two back-to-back `TranscriptAppended` for the same session are equal
     * data-class instances, so the second would vanish) and conflates
     * whatever a slow collector has not read yet. No replay: a waiter must
     * subscribe BEFORE dispatching the intent whose outcome it waits for
     * (`CoroutineStart.UNDISPATCHED` does that — see `NewSessionScreen`).
     * The buffer only protects slow collectors from each other; it is not a
     * history.
     */
    private val _events = MutableSharedFlow<CoreEvent>(
        extraBufferCapacity = 64,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    val events: SharedFlow<CoreEvent> = _events.asSharedFlow()

    /**
     * Where the terminal on screen takes its output (`CoreEvent.TerminalOutput`),
     * called on the core's thread. Kept off [events] on purpose: a shell can
     * send a frame every 16 ms, which would push every other event out of
     * that flow's small buffer, and dropping a terminal frame there would
     * leave a hole in the screen that no offset check could see. Set by the
     * terminal screen before it opens or attaches, so a replay that answers
     * at once is not missed; null while no terminal is on screen.
     */
    @Volatile
    var terminalOutput: ((CoreEvent.TerminalOutput) -> Unit)? = null

    private val _machines = MutableStateFlow<UniffiMachinesView?>(null)
    val machines: StateFlow<UniffiMachinesView?> = _machines.asStateFlow()

    /** Selection + optimistic card-response bookkeeping — see
     *  `crates/client-ffi/src/views.rs`'s doc comment for why this is a
     *  narrowed projection rather than the real (much larger) `UiView`. */
    private val _ui = MutableStateFlow<UniffiUiView?>(null)
    val ui: StateFlow<UniffiUiView?> = _ui.asStateFlow()

    private val _outbox = MutableStateFlow<UniffiOutboxView?>(null)
    val outbox: StateFlow<UniffiOutboxView?> = _outbox.asStateFlow()

    private val _settings = MutableStateFlow<UniffiSettingsView?>(null)
    val settings: StateFlow<UniffiSettingsView?> = _settings.asStateFlow()

    private val _quickPrompts = MutableStateFlow<UniffiQuickPromptsView?>(null)
    val quickPrompts: StateFlow<UniffiQuickPromptsView?> = _quickPrompts.asStateFlow()

    /** Placeholder cards for sessions the bridge announced but that never
     *  became real (`pending`) or failed to start (`failed`, stays until the
     *  user dismisses) — the sidebar renders them above/interleaved with the
     *  real session cards. */
    private val _pendingSessions = MutableStateFlow<UniffiPendingSessionsView?>(null)
    val pendingSessions: StateFlow<UniffiPendingSessionsView?> = _pendingSessions.asStateFlow()

    /** The sessions with something for the user, across machines — built
     *  from the machines AND the unread set, so re-read on a change of
     *  either slice. */
    private val _inbox = MutableStateFlow<UniffiInboxView?>(null)
    val inbox: StateFlow<UniffiInboxView?> = _inbox.asStateFlow()

    private val _pairing = MutableStateFlow<UniffiPairingView?>(null)
    val pairing: StateFlow<UniffiPairingView?> = _pairing.asStateFlow()

    /**
     * Re-reads one view slice on request. Reads for a slice never overlap and
     * requests arriving mid-read collapse into ONE follow-up read, so an
     * older snapshot can never land after — and overwrite — a newer one (two
     * independent concurrent reads could complete in either order), and a
     * burst of `StateChanged` events costs at most two FFI round trips.
     */
    private inner class SliceRefresher<T>(sink: MutableStateFlow<T?>, read: suspend () -> T) {
        private val requests = Channel<Unit>(Channel.CONFLATED)

        init {
            scope.launch {
                for (request in requests) {
                    // An FFI read failure logs and keeps the loop alive:
                    // subsequent requests are re-read, not silent drops.
                    try {
                        sink.value = read()
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        Log.w("codedeck", "slice read failed: ${e::class.simpleName}: ${e.message?.take(160)}")
                    }
                }
            }
        }

        fun request() {
            requests.trySend(Unit)
        }
    }

    private val machinesRefresher = SliceRefresher(_machines) { core.machinesView() }
    private val uiRefresher = SliceRefresher(_ui) { core.uiView() }
    private val outboxRefresher = SliceRefresher(_outbox) { core.outboxView() }
    private val settingsRefresher = SliceRefresher(_settings) { core.settingsView() }
    private val quickPromptsRefresher = SliceRefresher(_quickPrompts) { core.quickPromptsView() }
    private val pendingSessionsRefresher = SliceRefresher(_pendingSessions) { core.pendingSessionsView() }
    private val pairingRefresher = SliceRefresher(_pairing) { core.pairingView() }
    private val inboxRefresher = SliceRefresher(_inbox) { core.inboxView() }

    // Constructed last: `Core` holds `this` as its listener and may call back
    // from its own thread straight away, so every field a callback touches
    // (the refreshers above) must already be initialized.
    private val core: Core = Core(identity, sessionKeys, this, notifier, CoreHttpFetch(), dbPath, proxy, tor, deviceLabel)

    fun start() {
        core.start()
        // First hydration: nothing has changed yet, so no `StateChanged`
        // will fire on its own — fetch each slice once up front. Mirrors
        // `apps/mobile`'s `hydrateFromCore` fix (see this repo's own
        // addendum on the C1 regression that pattern closed): without an
        // explicit initial fetch, a freshly-attached listener has nothing to
        // show until the first unrelated event happens to land.
        refreshMachines()
        refreshUi()
        refreshOutbox()
        refreshSettings()
        refreshQuickPrompts()
        refreshPendingSessions()
        refreshPairing()
        refreshInbox()
    }

    fun stop() = core.stop()

    /** Stop for good and wait for the core's thread to end (its database is
     *  closed then). Blocking. */
    fun shutdown() = core.shutdown()

    /** The OS backgrounded the app — debounced, never tears a healthy socket.
     *  Called from `platform/StayConnectedService.kt`'s `ProcessLifecycleOwner`
     *  observer. */
    fun pause() = core.pause()

    /** The OS foregrounded the app. */
    fun resume() = core.resume()

    /** Check the relay connections and repair what is broken; returns within
     *  a few seconds. Called from the stay-connected keep-alive alarm. */
    suspend fun keepalive() = core.keepalive()

    /** Whether the device has a usable network — see `Connectivity`. */
    fun setOnline(online: Boolean) = core.setOnline(online)

    /**
     * Hand [intent] to the core. Callers fire and forget from a UI scope, so
     * a refused intent (a value the core does not know) or a fault in the
     * core is logged here rather than crashing the app; what the user needs
     * to see of a failure arrives as a core event.
     */
    suspend fun dispatch(intent: UniffiIntent) {
        try {
            core.dispatch(intent)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            // The intent's kind only: its fields may hold secrets.
            Log.w("codedeck", "intent ${intent::class.simpleName} refused: ${e::class.simpleName}: ${e.message?.take(160)}")
        }
    }

    /**
     * [dispatch] on the host's own scope, for a caller whose scope is going
     * away — a screen telling the core it closed, from its `onDispose`, where
     * a launch on the composition's scope would be cancelled before it ran.
     */
    fun dispatchDetached(intent: UniffiIntent) {
        scope.launch { dispatch(intent) }
    }

    /**
     * The phone's own Nostr id in bech32 `npub1…` form — derived by the core
     * at construction from the identity secret it holds, so callers get the
     * answer without ever touching that secret themselves. A pure field read
     * on the Rust side; screens still fetch it once off the main thread (see
     * `PairingScreen`).
     */
    fun identityNpub(): String = core.identityNpub()

    /**
     * One session's grouped, ready-to-render transcript, as deltas each taken
     * against the one before (the first is the whole transcript) — emits once
     * immediately, then again on every `CoreEvent` that could have changed
     * it: `TranscriptAppended` naming this exact session, or a `StateChanged`
     * on the `TRANSCRIPT` slice (sync-status-only changes, e.g. a gap being
     * filled) or the `UI` slice (a card being answered flips
     * `respondedCards`, which `TranscriptRowsView`'s pending-permission
     * projection reads). A screen collects this for as long as it shows that
     * session; cancelling the collection (leaving the screen) stops it.
     *
     * The event subscription is in place BEFORE the initial read (the
     * synthetic trigger is emitted from `onSubscription`), so an append that
     * lands between the two is never missed. Triggers that arrive while a
     * read is in flight are conflated into one follow-up read — a streaming
     * turn appends far faster than a full view needs re-reading. A
     * collector must apply every delta, in order, to one copy.
     */
    fun transcriptFlow(machine: String, sessionId: String): Flow<UniffiTranscriptDelta> {
        var since = 0uL
        return events
            .onSubscription { emit(CoreEvent.StateChanged(SliceId.TRANSCRIPT)) }
            .filter { event ->
                when (event) {
                    is CoreEvent.TranscriptAppended -> event.machine == machine && event.sessionId == sessionId
                    is CoreEvent.StateChanged -> event.slice == SliceId.TRANSCRIPT || event.slice == SliceId.UI
                    else -> false
                }
            }
            .conflate()
            .map { core.transcriptDelta(machine, sessionId, since).also { since = it.revision } }
    }

    /**
     * The replies the agent is still writing in this session, in the order
     * they started, each with its whole text so far: folded from the
     * `LiveText` events, which the core sends only for the session on screen.
     * Starts empty — a row already growing when the screen opened shows, whole,
     * from its next piece (the core kept it). A row goes when its entry lands
     * or the session stops running.
     */
    fun liveTextFlow(machine: String, sessionId: String): Flow<List<LiveReply>> {
        var next = 0L
        return events
            .filterIsInstance<CoreEvent.LiveText>()
            .filter { it.machine == machine && it.sessionId == sessionId }
            .runningFold(emptyList<LiveReply>()) { rows, event ->
                val text = event.text
                val at = rows.indexOfFirst { it.key == event.key }
                when {
                    text == null -> rows.filterNot { it.key == event.key }
                    at < 0 -> rows + LiveReply(event.key, text, ++next)
                    else -> rows.toMutableList().also { it[at] = it[at].copy(text = text) }
                }
            }
    }

    override fun connectionChanged(view: ConnectionView) {
        _connection.value = view
    }

    override fun onEvent(event: CoreEvent) {
        if (event is CoreEvent.TerminalOutput) {
            terminalOutput?.invoke(event)
            return
        }
        _events.tryEmit(event)
        when (event) {
            is CoreEvent.StateChanged -> when (event.slice) {
                SliceId.MACHINES -> {
                    refreshMachines()
                    refreshInbox()
                }
                SliceId.UI -> {
                    refreshUi()
                    refreshInbox()
                }
                SliceId.OUTBOX -> refreshOutbox()
                SliceId.SETTINGS -> refreshSettings()
                SliceId.QUICK_PROMPTS -> refreshQuickPrompts()
                SliceId.PENDING_SESSIONS -> refreshPendingSessions()
                SliceId.PAIRING -> refreshPairing()
                else -> {}
            }
            else -> {}
        }
    }

    override fun actionFailed(kind: ActionFailedKind) {
        // Also surfaced as a CoreEvent.ActionFailed on `events` (client-runtime
        // emits both) — that flow is what `ui/ActionFailedBanner.kt`, mounted
        // once at the shell's root, watches to show the transient failure
        // banner, so nothing extra is needed in this callback.
    }

    private fun refreshMachines() = machinesRefresher.request()

    /** Re-read the inbox: it ages with the machines' heartbeats, which no
     *  event announces, so a screen showing it asks on its own tick. */
    fun refreshInbox() = inboxRefresher.request()

    private fun refreshUi() = uiRefresher.request()

    private fun refreshOutbox() = outboxRefresher.request()

    private fun refreshSettings() = settingsRefresher.request()

    private fun refreshQuickPrompts() = quickPromptsRefresher.request()

    private fun refreshPendingSessions() = pendingSessionsRefresher.request()

    private fun refreshPairing() = pairingRefresher.request()
}

/**
 * This phone's name for the bridge's terminal allowlist and its refusal
 * message, built from the platform's own model string ([model]) and the
 * manufacturer. The make is added only when the model does not already name
 * it: a "Google Pixel 8a" says nothing "Pixel 8a" does not, while a bare
 * model code like "SM-S918B" names no make on its own. The manufacturer is
 * capitalized because `Build.MANUFACTURER` is often lowercase ("samsung").
 *
 * The bridge sanitizes and caps the name before showing it (see
 * `CoreConfig::device_label`), so a name that is empty here is simply no
 * name.
 */
internal fun deviceLabel(manufacturer: String, model: String): String {
    val make = capitalizeAscii(manufacturer.trim())
    val name = model.trim()
    return when {
        name.isEmpty() -> make
        make.isEmpty() -> name
        // Already names its make: either it starts with the make, or it reads
        // as a product name (it carries lowercase) rather than a model code.
        name.startsWith(make, ignoreCase = true) || name.any { it.isLowerCase() } -> name
        else -> "$make $name"
    }.ifBlank { "Android device" }
}

private fun capitalizeAscii(value: String): String =
    if (value.isEmpty()) "" else value.take(1).uppercase() + value.drop(1)
