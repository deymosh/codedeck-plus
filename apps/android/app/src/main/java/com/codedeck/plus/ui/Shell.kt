package com.codedeck.plus.ui

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.codedeck.plus.core.CoreHost
import com.codedeck.plus.ui.screens.NewSessionScreen
import com.codedeck.plus.ui.screens.SessionsScreen
import com.codedeck.plus.platform.Login
import com.codedeck.plus.ui.screens.LogsScreen
import com.codedeck.plus.ui.screens.MachineSettingsScreen
import com.codedeck.plus.ui.screens.WebSignInScreen
import com.codedeck.plus.ui.screens.PairingScreen
import com.codedeck.plus.ui.screens.McpScreen
import com.codedeck.plus.ui.screens.AgentSettingsScreen
import com.codedeck.plus.ui.screens.PermissionRulesScreen
import com.codedeck.plus.ui.screens.PluginsScreen
import com.codedeck.plus.ui.screens.ProvidersScreen
import com.codedeck.plus.ui.screens.SettingsScreen
import com.codedeck.plus.ui.screens.TerminalScreen
import com.codedeck.plus.ui.session.SessionScreen
import com.codedeck.plus.ui.theme.Tokens
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.client_ffi.UniffiIntent

/** Which full-screen page the shell shows. Exactly one at a time, whatever
 *  the orientation or window width: the sessions list is the home page and
 *  every other page replaces it until Back returns there. */
private sealed interface Screen {
    data object Sessions : Screen
    data class Session(val machine: String, val sessionId: String) : Screen
    data class NewSession(val machine: String) : Screen
    data object Settings : Screen
    data object Logs : Screen
    data object Pairing : Screen
    /** A machine's settings page, opened from its name on the sessions list. */
    data class Machine(val machine: String) : Screen
    /** Signing a browser in to a machine's web page, opened from the machine's page. */
    data class WebSignIn(val machine: String) : Screen
    /** One agent's page on a machine, opened from the machine's page. */
    data class Agent(val machine: String, val agent: String) : Screen
    /** One agent's plugins on a machine, opened from the agent's page. */
    data class Plugins(val machine: String, val agent: String) : Screen
    data class Mcp(val machine: String, val agent: String) : Screen
    data class PermissionRules(val machine: String, val agent: String) : Screen
    data class Providers(val machine: String, val agent: String) : Screen
    /**
     * A terminal on [machine]: [term] attaches to a running one, null opens
     * a new one — in [session]'s directory when opened from a session.
     */
    data class Terminal(val machine: String, val term: String?, val session: String?) : Screen
}

/** [Screen] as a flat string list: what [ScreenSaver] stores, and (joined)
 *  the key the page's own saved state is kept under. */
private fun Screen.parts(): List<String> = when (this) {
    Screen.Sessions -> listOf("sessions")
    is Screen.Session -> listOf("session", machine, sessionId)
    is Screen.NewSession -> listOf("new-session", machine)
    Screen.Settings -> listOf("settings")
    Screen.Logs -> listOf("logs")
    Screen.Pairing -> listOf("pairing")
    is Screen.Machine -> listOf("machine", machine)
    is Screen.WebSignIn -> listOf("web-sign-in", machine)
    is Screen.Agent -> listOf("agent", machine, agent)
    is Screen.Plugins -> listOf("plugins", machine, agent)
    is Screen.Mcp -> listOf("mcp", machine, agent)
    is Screen.PermissionRules -> listOf("permission-rules", machine, agent)
    is Screen.Providers -> listOf("providers", machine, agent)
    is Screen.Terminal -> listOf("terminal", machine, term.orEmpty(), session.orEmpty())
}

private fun Screen.stateKey(): String = parts().joinToString("/")

/** How far below the sessions list a page sits: Back from a page goes to a
 *  shallower one. */
private fun Screen.depth(): Int = when (this) {
    Screen.Sessions -> 0
    Screen.Logs, is Screen.Agent, is Screen.Terminal, is Screen.WebSignIn -> 2
    is Screen.Plugins, is Screen.Mcp, is Screen.PermissionRules, is Screen.Providers -> 3
    else -> 1
}

/** Saves [Screen] as a flat string list, so the open page survives rotation
 *  and process recreation. */
private val ScreenSaver = listSaver<Screen, String>(
    save = { it.parts() },
    restore = { saved ->
        when (saved.firstOrNull()) {
            "session" -> Screen.Session(saved[1], saved[2])
            "new-session" -> Screen.NewSession(saved[1])
            "settings" -> Screen.Settings
            "logs" -> Screen.Logs
            "pairing" -> Screen.Pairing
            "machine" -> Screen.Machine(saved[1])
            "web-sign-in" -> Screen.WebSignIn(saved[1])
            "agent" -> Screen.Agent(saved[1], saved[2])
            "plugins" -> Screen.Plugins(saved[1], saved[2])
            "mcp" -> Screen.Mcp(saved[1], saved[2])
            "permission-rules" -> Screen.PermissionRules(saved[1], saved[2])
            "providers" -> Screen.Providers(saved[1], saved[2])
            "terminal" -> Screen.Terminal(saved[1], saved[2].ifEmpty { null }, saved[3].ifEmpty { null })
            else -> Screen.Sessions
        }
    },
)

/** A session the shell should open, from outside the composition (a
 *  notification tap or a `codedeck://session/…` link). */
data class OpenSessionRequest(val machine: String, val sessionId: String)

/** A just-created session to open once the bridge reports it: its id is not
 *  known when the create is sent, so the first session on [machine] that is
 *  not in [knownIds] is the new one. A fork's carries the prompt its
 *  composer opens with. */
private data class AwaitedSession(val machine: String, val knownIds: Set<String>, val draft: String? = null)

/** The text a session's composer opens with, once. */
private data class OpeningDraft(val sessionId: String, val text: String)

/** How long the shell keeps waiting for a created session to appear before
 *  it stops trying to open it; the list's pending card still tracks it. */
private const val AWAIT_CREATED_SESSION_MS = 120_000L

/**
 * App shell — one full-screen page at a time, driven by a single saved
 * [Screen]. The sessions list (`SessionsScreen`) is home; a session, New
 * Session, Settings, a machine's page and Pairing each replace it, and Back
 * returns to it. Logs is opened from Settings, and Back returns there.
 *
 * Which session is open is this navigation state, not the core's selection:
 * opening a session also dispatches `SelectSession`, and leaving it clears
 * the selection (the core's unread and notification bookkeeping follow
 * both), but re-selecting the already-selected
 * session changes nothing in the core, so navigation cannot be derived from
 * selection changes. [openRequest] is the explicit channel for opens that
 * start outside the composition; the shell consumes it through
 * [onOpenRequestHandled].
 *
 * The undo toast (`UndoToast.kt`) and the action-failed banner are mounted
 * here at the root so they are reachable from any page.
 */
@Composable
fun Shell(
    core: CoreHost,
    openRequest: OpenSessionRequest? = null,
    onOpenRequestHandled: () -> Unit = {},
    login: Login? = null,
    onLogOut: () -> Unit = {},
) {
    val machinesView by core.machines.collectAsState()
    val connection by core.connection.collectAsState()
    val ui by core.ui.collectAsState()
    val pairing by core.pairing.collectAsState()
    val settings by core.settings.collectAsState()
    val pendingSessions by core.pendingSessions.collectAsState()
    val inbox by core.inbox.collectAsState()
    val scope = rememberCoroutineScope()

    val machines = machinesView?.machines ?: emptyList()
    val selectedMachine = ui?.selectedMachine
    val selectedSession = ui?.selectedSession

    var screen by rememberSaveable(stateSaver = ScreenSaver) { mutableStateOf<Screen>(Screen.Sessions) }
    var awaited by remember { mutableStateOf<AwaitedSession?>(null) }
    var openingDraft by remember { mutableStateOf<OpeningDraft?>(null) }

    // Each page's saved UI state (scroll position, expanded rows, a half-typed
    // field) is kept while a deeper page is open over it, so Back returns to
    // the page as it was left. A page left for one no deeper than itself is
    // forgotten: opening it again later starts at the top.
    val pages = rememberSaveableStateHolder()
    fun go(next: Screen) {
        val left = screen
        if (left != next && next.depth() <= left.depth()) pages.removeState(left.stateKey())
        screen = next
    }

    fun openSession(machine: String, sessionId: String) {
        awaited = null
        go(Screen.Session(machine, sessionId))
        scope.launch { core.dispatch(UniffiIntent.SelectSession(machine, sessionId)) }
    }

    // A terminal opened from a session goes back to it — selected again, as
    // any open of a session is — and one opened from its machine's page there.
    fun leaveTerminal(terminal: Screen.Terminal) {
        val session = terminal.session
        if (session != null) openSession(terminal.machine, session) else go(Screen.Machine(terminal.machine))
    }

    // The app always starts on the sessions list, paired or not: pairing
    // opens only when the user asks for it (the list's pair button, its empty
    // state) or a pairing link is in progress. Guessing "first run" from an
    // empty machine list misfired whenever the list read empty for a moment
    // at startup, dropping a paired phone onto the pairing screen.
    //
    // A deep link (`codedeck://pair…`) can stage or begin a pair from
    // anywhere in the app — surface it regardless of what's currently open.
    // Only a pair in progress counts: the core outlives this activity, so a
    // finished pair (`paired`, `failed`) is still its state when the app is
    // reopened, and must not pull the user back to pairing.
    LaunchedEffect(pairing?.phase, pairing?.staged) {
        val p = pairing
        if (p != null && (p.phase == "awaiting-ack" || p.staged != null)) go(Screen.Pairing)
    }

    LaunchedEffect(openRequest) {
        val request = openRequest ?: return@LaunchedEffect
        openSession(request.machine, request.sessionId)
        onOpenRequestHandled()
    }

    // Open a just-created session as soon as it shows up — unless the user
    // has already moved on from the list in the meantime.
    LaunchedEffect(awaited, machines) {
        val wait = awaited ?: return@LaunchedEffect
        val machine = machines.find { it.pubkeyHex == wait.machine } ?: return@LaunchedEffect
        val created = machine.sessions.firstOrNull { it.id !in wait.knownIds } ?: return@LaunchedEffect
        if (screen == Screen.Sessions) {
            openingDraft = wait.draft?.let { OpeningDraft(created.id, it) }
            openSession(wait.machine, created.id)
        } else {
            awaited = null
        }
    }
    LaunchedEffect(awaited) {
        if (awaited == null) return@LaunchedEffect
        delay(AWAIT_CREATED_SESSION_MS)
        awaited = null
    }

    // A session deleted while open (another device, the bridge) clears the
    // core's selection; fall back to the list instead of an empty page. Only
    // a non-null → null change counts: a freshly opened session may not be
    // selected in the core yet.
    var previousSelection by remember { mutableStateOf(selectedSession) }
    LaunchedEffect(selectedSession) {
        if (previousSelection != null && selectedSession == null && screen is Screen.Session) {
            go(Screen.Sessions)
        }
        previousSelection = selectedSession
    }

    // The core's selection is what it treats as "the session on screen": that
    // session gets no notification and no unread dot. So leaving a session
    // page (Back to the list, Settings, …) deselects it, or the session just
    // left would keep going silent. Keyed on the selection too, so a select
    // that lands after the user already left is undone as well.
    LaunchedEffect(screen, selectedSession) {
        val machine = selectedMachine
        if (screen !is Screen.Session && selectedSession != null && machine != null) {
            core.dispatch(UniffiIntent.SelectSession(machine, null))
        }
    }

    // The failure banner and the undo toast both float over the content, so
    // neither shifts the screen under the user's finger: the banner over the
    // top (a tap dismisses it early to uncover the header controls it sits
    // on), the toast over the bottom for its few seconds.
    Box(Modifier.fillMaxSize()) {
        // System Back on any page returns to the sessions list, like each
        // page's own close/back control; Back on the list leaves the app.
        // The log is opened from Settings, an agent's page from its machine's
        // and the agent's own pages (plugins, ...) from it, so Back returns
        // there.
        if (screen != Screen.Sessions) {
            BackHandler {
                (screen as? Screen.Terminal)?.let { leaveTerminal(it); return@BackHandler }
                go(
                    when (val current = screen) {
                        Screen.Logs -> Screen.Settings
                        is Screen.Agent -> Screen.Machine(current.machine)
                        is Screen.WebSignIn -> Screen.Machine(current.machine)
                        is Screen.Plugins -> Screen.Agent(current.machine, current.agent)
                        is Screen.Mcp -> Screen.Agent(current.machine, current.agent)
                        is Screen.PermissionRules -> Screen.Agent(current.machine, current.agent)
                        is Screen.Providers -> Screen.Agent(current.machine, current.agent)
                        else -> Screen.Sessions
                    },
                )
            }
        }
        val current = screen
        pages.SaveableStateProvider(current.stateKey()) {
            when (current) {
                Screen.Settings -> SettingsScreen(
                    core,
                    login = login,
                    onLogOut = onLogOut,
                    onOpenLogs = { go(Screen.Logs) },
                    onPairMachine = { go(Screen.Pairing) },
                    onClose = { go(Screen.Sessions) },
                )
                is Screen.Machine -> MachineSettingsScreen(
                    core,
                    current.machine,
                    onBack = { go(Screen.Sessions) },
                    onOpenAgent = { agent -> go(Screen.Agent(current.machine, agent)) },
                    onOpenTerminal = { term -> go(Screen.Terminal(current.machine, term, session = null)) },
                    onOpenWebSignIn = { go(Screen.WebSignIn(current.machine)) },
                )
                is Screen.Terminal -> TerminalScreen(
                    core,
                    current.machine,
                    current.term,
                    current.session,
                    onBack = { leaveTerminal(current) },
                )
                is Screen.WebSignIn -> WebSignInScreen(core, current.machine, onBack = { go(Screen.Machine(current.machine)) })
                is Screen.Agent -> AgentSettingsScreen(
                    core,
                    current.machine,
                    current.agent,
                    onBack = { go(Screen.Machine(current.machine)) },
                    onOpenProviders = { go(Screen.Providers(current.machine, current.agent)) },
                    onOpenPlugins = { go(Screen.Plugins(current.machine, current.agent)) },
                    onOpenMcp = { go(Screen.Mcp(current.machine, current.agent)) },
                    onOpenPermissionRules = { go(Screen.PermissionRules(current.machine, current.agent)) },
                )
                is Screen.Plugins -> PluginsScreen(core, current.machine, current.agent, onBack = { go(Screen.Agent(current.machine, current.agent)) })
                is Screen.Mcp -> McpScreen(core, current.machine, current.agent, onBack = { go(Screen.Agent(current.machine, current.agent)) })
                is Screen.PermissionRules -> PermissionRulesScreen(core, current.machine, current.agent, onBack = { go(Screen.Agent(current.machine, current.agent)) })
                is Screen.Providers -> ProvidersScreen(core, current.machine, current.agent, onBack = { go(Screen.Agent(current.machine, current.agent)) })
                Screen.Logs -> LogsScreen(onBack = { go(Screen.Settings) })
                Screen.Pairing -> PairingScreen(core, onClose = { go(Screen.Sessions) })
                is Screen.NewSession -> NewSessionScreen(
                    core,
                    machinePubkey = current.machine,
                    onClose = { go(Screen.Sessions) },
                    onCreated = { knownIds ->
                        awaited = AwaitedSession(current.machine, knownIds)
                        go(Screen.Sessions)
                    },
                )
                is Screen.Session -> SessionScreen(
                    core,
                    current.machine,
                    current.sessionId,
                    onBack = { go(Screen.Sessions) },
                    onOpenTerminal = { go(Screen.Terminal(current.machine, term = null, session = current.sessionId)) },
                    // The list shows the fork's card until it is ready, then
                    // it opens, its composer holding the prompt.
                    onForked = { knownIds, prompt ->
                        awaited = AwaitedSession(current.machine, knownIds, prompt)
                        go(Screen.Sessions)
                    },
                    initialDraft = openingDraft?.takeIf { it.sessionId == current.sessionId }?.text,
                    onDraftTaken = { openingDraft = null },
                    modifier = Modifier.fillMaxSize().background(Tokens.Bg),
                )
                Screen.Sessions -> SessionsScreen(
                    core = core,
                    machines = machines,
                    pendingSessions = pendingSessions?.pending.orEmpty(),
                    inbox = inbox?.entries.orEmpty(),
                    connectionStatus = connection?.status,
                    needsPairingCheck = connection?.needsPairingCheck ?: false,
                    showCommitBadge = settings?.showCommitBadge ?: false,
                    unreadSessions = ui?.unreadSessions.orEmpty().toSet(),
                    selectedMachine = selectedMachine,
                    selectedSession = selectedSession,
                    onSelectSession = ::openSession,
                    onNewSession = { go(Screen.NewSession(it)) },
                    onOpenMachine = { go(Screen.Machine(it)) },
                    onOpenSettings = { go(Screen.Settings) },
                    onOpenPairing = { go(Screen.Pairing) },
                    modifier = Modifier.fillMaxSize(),
                )
            }
        }
        ActionFailedBanner(core, Modifier.align(Alignment.TopCenter))
        // Undo toast for an optimistic session delete — at the shell's root so it
        // is visible on whichever screen is showing. Emits nothing while no undo
        // window is open.
        // Above the pairing button on the sessions list.
        UndoToast(
            core,
            Modifier
                .align(Alignment.BottomCenter)
                .padding(bottom = if (screen == Screen.Sessions) 88.dp else Tokens.Space2),
        )
    }
}
