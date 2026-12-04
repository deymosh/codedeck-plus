package com.codedeck.plus.ui

import androidx.activity.compose.LocalActivityResultRegistryOwner
import androidx.compose.foundation.background
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import app.cash.paparazzi.DeviceConfig
import app.cash.paparazzi.Paparazzi
import com.android.resources.Density
import com.codedeck.plus.ui.DesignFixtures.NOW
import com.codedeck.plus.ui.DesignFixtures.buildBox
import com.codedeck.plus.ui.DesignFixtures.claude
import com.codedeck.plus.ui.DesignFixtures.quickPrompts
import com.codedeck.plus.ui.DesignFixtures.settings
import com.codedeck.plus.ui.DesignFixtures.workstation
import com.codedeck.plus.ui.screens.AddView
import com.codedeck.plus.ui.screens.AppearancePage
import com.codedeck.plus.ui.screens.SessionsContent
import com.codedeck.plus.ui.screens.MachineTerminalsGroup
import com.codedeck.plus.ui.screens.TERMINAL_CAPABILITY
import com.codedeck.plus.ui.screens.TerminalContent
import com.codedeck.plus.ui.screens.ExtraKeysRow
import com.codedeck.plus.ui.screens.TerminalLockedContent
import com.codedeck.plus.ui.components.Field
import com.codedeck.plus.ui.components.Page
import androidx.compose.material3.Text
import com.codedeck.plus.ui.screens.WebSignInContent
import com.codedeck.plus.ui.screens.McpContent
import com.codedeck.plus.ui.screens.PermissionRulesContent
import com.codedeck.plus.ui.screens.ConnectionPage
import com.codedeck.plus.ui.screens.LogsContent
import com.codedeck.plus.ui.screens.AgentSettingsContent
import com.codedeck.plus.ui.screens.MachineSettingsContent
import com.codedeck.plus.ui.screens.MessagesPage
import com.codedeck.plus.ui.screens.NewSessionBody
import com.codedeck.plus.ui.screens.NotificationsPage
import com.codedeck.plus.ui.screens.PairingBody
import com.codedeck.plus.ui.screens.PluginsContent
import com.codedeck.plus.ui.screens.AccountsStep
import com.codedeck.plus.ui.screens.ProviderEditor
import com.codedeck.plus.ui.screens.ProvidersContent
import com.codedeck.plus.ui.screens.UploadsPage
import com.codedeck.plus.ui.transcript.DisplayEntry
import com.codedeck.plus.ui.screens.AccountPage
import com.codedeck.plus.ui.screens.BackupPage
import com.codedeck.plus.ui.screens.RestoreContent
import uniffi.client_ffi.UniffiAgentPermissionRules
import uniffi.client_ffi.UniffiAttachedTerminal
import uniffi.client_ffi.UniffiTerminalEnded
import uniffi.client_ffi.UniffiTerminalInfo
import uniffi.client_ffi.UniffiTerminalRefusal
import uniffi.client_ffi.UniffiWebBrowser
import uniffi.client_ffi.UniffiWebSignIn
import uniffi.client_ffi.UniffiWebSignInState
import uniffi.client_ffi.UniffiQueuedInput
import uniffi.client_ffi.UniffiUsageData
import uniffi.client_ffi.UniffiBackupStatus
import uniffi.client_ffi.UniffiBackupView
import com.codedeck.plus.ui.screens.SettingsHub
import com.codedeck.plus.ui.session.Composer
import com.codedeck.plus.ui.session.QuickPromptStrip
import com.codedeck.plus.ui.session.QueuedStrip
import com.codedeck.plus.ui.session.ContextDetails
import com.codedeck.plus.ui.session.ContextRing
import com.codedeck.plus.ui.session.OptionsPage
import com.codedeck.plus.ui.session.SessionOptionsChip
import com.codedeck.plus.ui.session.SessionOptionsList
import androidx.compose.foundation.layout.Box
import uniffi.client_ffi.UniffiUsageWindow
import com.codedeck.plus.ui.session.SessionTopBar
import com.codedeck.plus.ui.session.SlashCommandMenu
import com.codedeck.plus.ui.theme.CodeDeckTheme
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.TranscriptList
import kotlinx.coroutines.flow.MutableSharedFlow
import org.junit.Rule
import org.junit.Test
import uniffi.client_ffi.UniffiPairingView
import uniffi.client_ffi.UniffiInboxEntry
import uniffi.client_ffi.UniffiPendingSession
import uniffi.client_runtime.CoreEvent
import com.codedeck.plus.ui.components.AgentLook
import com.codedeck.plus.ui.components.LocalAgentLook
import com.codedeck.plus.ui.session.SessionModeChip
import com.codedeck.plus.ui.session.SessionOptions
import com.codedeck.plus.ui.session.ApprovalDock
import com.codedeck.plus.ui.session.DockCard
import com.codedeck.plus.ui.session.DockReturnBar
import com.codedeck.plus.ui.session.dockedCardOf
import com.codedeck.plus.ui.transcript.PendingPermissionSummary

/** Every page as the user sees it, from fixed data (see [DesignFixtures]). */
private val pages: Map<String, @Composable () -> Unit> = linkedMapOf(
    "home" to {
        SessionsContent(
            machines = listOf(workstation, buildBox),
            pendingSessions = listOf(UniffiPendingSession("p1", buildBox.pubkeyHex, buildBox.name, "t", "pending", null, 1uL)),
            inbox = listOf(
                UniffiInboxEntry(workstation.pubkeyHex, "s2", "needs-you"),
                UniffiInboxEntry(workstation.pubkeyHex, "s1", "working"),
                UniffiInboxEntry(workstation.pubkeyHex, "s3", "done"),
            ),
            filter = null, onFilter = {},
            connectionStatus = "connected", needsPairingCheck = false, showCommitBadge = true,
            unreadSessions = setOf(sessionKeyOf(workstation.pubkeyHex, "s3")),
            selectedMachine = workstation.pubkeyHex, selectedSession = "s1", now = NOW, refreshing = false,
            onRefresh = {}, onSelectSession = { _, _ -> }, onNewSession = {}, onOpenMachine = {},
            onDeleteSession = { _, _, _ -> }, onDismissPending = {}, onOpenSettings = {}, onOpenPairing = {},
        )
    },
    // One bucket across machines: each card says which machine it is on.
    "home_inbox_done" to {
        SessionsContent(
            machines = listOf(workstation, buildBox), pendingSessions = emptyList(),
            inbox = listOf(
                UniffiInboxEntry(workstation.pubkeyHex, "s2", "needs-you"),
                UniffiInboxEntry(workstation.pubkeyHex, "s1", "working"),
                UniffiInboxEntry(buildBox.pubkeyHex, "s4", "done"),
                UniffiInboxEntry(workstation.pubkeyHex, "s3", "done"),
            ),
            filter = "done", onFilter = {},
            connectionStatus = "connected", needsPairingCheck = false, showCommitBadge = true,
            unreadSessions = setOf(sessionKeyOf(workstation.pubkeyHex, "s3"), sessionKeyOf(buildBox.pubkeyHex, "s4")),
            selectedMachine = null, selectedSession = null, now = NOW, refreshing = false,
            onRefresh = {}, onSelectSession = { _, _ -> }, onNewSession = {}, onOpenMachine = {},
            onDeleteSession = { _, _, _ -> }, onDismissPending = {}, onOpenSettings = {}, onOpenPairing = {},
        )
    },
    "home_nothing_paired" to {
        SessionsContent(
            machines = emptyList(), pendingSessions = emptyList(), inbox = emptyList(), filter = null, onFilter = {},
            connectionStatus = "connecting", needsPairingCheck = false,
            showCommitBadge = true, unreadSessions = emptySet(), selectedMachine = null, selectedSession = null, now = NOW,
            refreshing = false, onRefresh = {}, onSelectSession = { _, _ -> }, onNewSession = {}, onOpenMachine = {},
            onDeleteSession = { _, _, _ -> }, onDismissPending = {}, onOpenSettings = {}, onOpenPairing = {},
        )
    },
    "session" to {
        Styled(claudeLook) {
            Column(Modifier.background(Tokens.Bg)) {
                SessionTopBar(
                    title = "Fix the flaky reconnect test", workspace = "/home/me/code/codedeck-plus", sessionState = "running", onBack = {},
                    trailing = { ContextRing(42.0, alert = Tokens.Danger) {} },
                )
                TranscriptList(
                    displayEntries = DesignFixtures.transcript(), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
                    syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = true,
                    activity = DesignFixtures.activity(), canStopTasks = true, dispatch = {}, modifier = Modifier.weight(1f),
                )
                QuickPromptStrip(quickPrompts) {}
                Composer(
                    draft = TextFieldState(""), placeholder = "Message…", canAttach = true, uploading = false,
                    canSend = false, onStop = {}, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
                    options = { SessionOptionsChip(DesignFixtures.claudeOptions) {} },
                    mode = { SessionModeChip(DesignFixtures.claudeOptions, claudeLook.modeColor) {} },
                )
            }
        }
    },
    "session_queued" to { QueuedSession(running = true) },
    "session_held" to { QueuedSession(running = false) },
    "session_new_claude" to { NewSession(claudeLook, DesignFixtures.claudeOptions, "Claude Code 2.1.283") },
    "session_new_opencode" to { NewSession(opencodeLook, DesignFixtures.opencodeOptions, "OpenCode 2.0.28") },
    "session_new_deepseek" to { NewSession(deepseekLook, DesignFixtures.deepseekOptions, "DeepSeek Harness 0.2.0-rc.2") },
    "session_new_qwen" to { NewSession(qwenLook, DesignFixtures.qwenOptions, "Qwen Code 0.25.2") },
    "transcript_qwen" to {
        Styled(qwenLook) {
            TranscriptList(
                displayEntries = DesignFixtures.transcript().take(7), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
                syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = true,
                activity = DesignFixtures.activity(), canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
            )
        }
    },
    "transcript_opencode" to {
        Styled(opencodeLook) {
            TranscriptList(
                displayEntries = DesignFixtures.transcript().take(7), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
                syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = true,
                activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
            )
        }
    },
    "session_composer_opencode" to {
        Column(Modifier.background(Tokens.Bg)) {
            Composer(
                draft = TextFieldState("Run the migration again and tell me what changed in the schema"), placeholder = "Message…",
                canAttach = false, uploading = false, canSend = true, onStop = null, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
                options = { SessionOptionsChip(DesignFixtures.opencodeOptions) {} },
                mode = { SessionModeChip(DesignFixtures.opencodeOptions, opencodeLook.modeColor) {} },
            )
        }
    },
    "session_options" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.claudeOptions, OptionsPage.Main, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_options_more" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.opencodeOptions, OptionsPage.Main, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_options_models" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.opencodeOptions, OptionsPage.Models, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_options_persona" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.opencodeOptions, OptionsPage.Persona, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_options_mcp" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.claudeOptions, OptionsPage.Mcp, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_options_effort" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.claudeOptions, OptionsPage.Effort, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "session_context" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            ContextDetails(
                percentage = 42.0, window = 200_000,
                usage = UniffiUsageData(
                    available = true, plan = "max",
                    windows = listOf(
                        UniffiUsageWindow("5h", 61.0, java.time.Instant.ofEpochMilli(NOW + 134 * 60_000).toString()),
                        UniffiUsageWindow("7d", 92.0, java.time.Instant.ofEpochMilli(NOW + 2 * 86_400_000 + 5 * 3_600_000).toString()),
                    ),
                    sessionCostUsd = 0.0371, context = DesignFixtures.contextBreakdown, fetchedAt = "2026-10-08T10:00:00Z",
                ),
                nowMs = NOW,
                onClose = {},
            )
        }
    },
    "session_commands" to {
        Column(Modifier.background(Tokens.Bg)) {
            SessionTopBar(
                title = "Fix the flaky reconnect test", workspace = "/home/me/code/codedeck-plus", sessionState = "idle", onBack = {},
                trailing = { ContextRing(42.0) {} },
            )
            TranscriptList(
                displayEntries = DesignFixtures.transcript(), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
                syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = false,
                activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.weight(1f),
            )
            SlashCommandMenu(DesignFixtures.commands, "co") {}
            Composer(
                draft = TextFieldState("/co"), placeholder = "Message…", canAttach = true, uploading = false,
                canSend = true, onStop = null, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
                options = { SessionOptionsChip(DesignFixtures.claudeOptions) {} },
                mode = { SessionModeChip(DesignFixtures.claudeOptions, claudeLook.modeColor) {} },
            )
        }
    },
    "session_dock_permission" to { DockedSession(DesignFixtures.waitingCards[3]) },
    "session_dock_hook" to { DockedSession(DesignFixtures.waitingCards[4]) },
    "session_dock_question" to { DockedSession(DesignFixtures.waitingCards[2]) },
    "session_dock_plan" to { DockedSession(DesignFixtures.waitingCards[1], before = DesignFixtures.waitingCards[0]) },
    "session_dock_hidden" to { DockedSession(DesignFixtures.waitingCards[3], hidden = true) },
    "transcript" to {
        // The first entries of the corpus, which the pinned-to-bottom session page scrolls past.
        TranscriptList(
            displayEntries = DesignFixtures.transcript().take(7), outboxItems = emptyList(), machine = workstation.pubkeyHex,
            sessionId = "s1", syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(),
            running = false, activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
        )
    },
    "transcript_plan" to {
        TranscriptList(
            displayEntries = DesignFixtures.waitingCards.take(2), outboxItems = emptyList(), machine = workstation.pubkeyHex,
            sessionId = "s1", syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(),
            running = false, activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
        )
    },
    "transcript_long" to {
        // Long enough to be cut into blocks: the plan's frame and the user's
        // bubble must still read as one each.
        val steps = (1..30).joinToString("\n\n") { i ->
            "### Step $i\n\nMove the reconnect logic behind the transport port, keep the backoff state in the core, " +
                "and cover the new path with a deterministic test that drives the clock by hand.\n\n" +
                "- Touches `crates/client-runtime/src/transport.rs`\n- Keeps the public surface unchanged"
        }
        val paste = (1..50).joinToString("\n\n") { "Log line $it: relay wss://relay.example.org dropped the socket after 75 s of silence." }
        TranscriptList(
            displayEntries = listOf(
                DisplayEntry.AgentMessage(1, "# Plan: a quieter reconnect\n\n$steps", isPlan = true),
                DisplayEntry.UserMessage(2, paste),
            ),
            outboxItems = emptyList(), machine = workstation.pubkeyHex,
            sessionId = "s1", syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(),
            running = false, activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
        )
    },
    "transcript_cards" to {
        TranscriptList(
            displayEntries = DesignFixtures.waitingCards.drop(2), outboxItems = emptyList(), machine = workstation.pubkeyHex,
            sessionId = "s1", syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(),
            running = false, activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.background(Tokens.Bg),
        )
    },
    "new_session" to {
        NewSessionBody(machine = workstation, events = MutableSharedFlow<CoreEvent>(), dispatch = {}, onClose = {}, onCreated = {})
    },
    "new_session_opencode" to {
        NewSessionBody(machine = workstation.copy(defaultAgent = "opencode"), events = MutableSharedFlow<CoreEvent>(), dispatch = {}, onClose = {}, onCreated = {})
    },
    "new_session_install" to {
        // The only agent failed to install: retrying comes before any option.
        val failed = DesignFixtures.deepseek.copy(installState = "failed", installError = "the download did not match the pinned checksum")
        NewSessionBody(machine = workstation.copy(agents = listOf(failed), defaultAgent = null), events = MutableSharedFlow<CoreEvent>(), dispatch = {}, onClose = {}, onCreated = {})
    },
    "pairing" to {
        CompositionLocalProvider(LocalActivityResultRegistryOwner provides DesignFixtures.noResults) {
            PairingBody(
                view = UniffiPairingView(phase = "idle", error = null, timedOut = false, staged = null, candidate = null),
                selfNpub = "npub1phonephonephonephonephonephonephonephonephonephonephon",
                dispatch = {},
                onClose = {},
            )
        }
    },
    "settings" to {
        SettingsHub(
            machines = listOf(buildBox, workstation), view = settings, npub = workstation.npub, signerLabel = "Amber", now = NOW,
            onOpen = {}, onPairMachine = {}, onOpenLogs = {}, onClose = {},
            // Fixed: the real one comes from the build and differs per machine.
            version = "1.0.0",
        )
    },
    "settings_machine" to {
        MachineSettingsContent(
            machine = workstation.copy(capabilities = listOf(TERMINAL_CAPABILITY)), connectedRelays = setOf("wss://relay.example.org"),
            credentialsStatus = null, now = NOW, dispatch = {}, onBack = {}, onOpenAgent = {},
            terminals = listOf(bashTerminal), onOpenTerminal = {}, onOpenWebSignIn = {},
        )
    },
    "settings_machine_update_needed" to {
        MachineSettingsContent(
            machine = workstation.copy(updateNeeded = "bridge"), connectedRelays = setOf("wss://relay.example.org"),
            credentialsStatus = null, now = NOW, dispatch = {}, onBack = {}, onOpenAgent = {},
            terminals = emptyList(), onOpenTerminal = {}, onOpenWebSignIn = {},
        )
    },
    "terminal_opening" to { Terminal(attached(term = null)) },
    "terminal_refused" to {
        Terminal(attached(term = null, refusal = UniffiTerminalRefusal("not-allowed", "3f9a1c0e7b2d4a58", "Pixel 8a")))
    },
    "terminal_ended" to { Terminal(attached(ended = UniffiTerminalEnded("exit", 0))) },
    "terminal_watching" to { Terminal(attached(writer = false)) },
    "terminal_running_ctrl" to { Terminal(attached(), ctrl = true) },
    "terminal_locked" to { TerminalLockedContent(available = true, onUnlock = {}, onBack = {}) },
    "terminal_locked_unavailable" to { TerminalLockedContent(available = false, onUnlock = {}, onBack = {}) },
    "session_options_terminal" to {
        Box(Modifier.background(Tokens.SurfaceRaised)) {
            SessionOptionsList(DesignFixtures.claudeOptions.copy(terminal = true), OptionsPage.Main, {}, {}, {}, {}, {}, { _, _ -> }, {}, {})
        }
    },
    "machine_terminals" to {
        Page(title = "Workstation", onBack = {}) {
            MachineTerminalsGroup(
                workstation.copy(capabilities = listOf(TERMINAL_CAPABILITY)),
                listOf(bashTerminal),
                NOW, onOpen = {}, onAttach = {},
            )
            MachineTerminalsGroup(workstation, emptyList(), NOW, onOpen = {}, onAttach = {})
        }
    },
    "web_sign_in" to { WebSignIn(signIn = null, code = "") },
    "web_sign_in_asking" to { WebSignIn(signIn = null, code = "", browsers = null) },
    "web_sign_in_none" to { WebSignIn(signIn = null, code = "", browsers = emptyList()) },
    "web_sign_in_sending" to { WebSignIn(UniffiWebSignIn("K7QM-4XTR", UniffiWebSignInState.SENDING), code = "K7QM-4XTR") },
    "web_sign_in_not_matched" to { WebSignIn(UniffiWebSignIn("K7QM-4XTR", UniffiWebSignInState.NOT_MATCHED), code = "K7QM-4XTR") },
    "web_sign_in_signed_in" to { WebSignIn(UniffiWebSignIn("K7QM-4XTR", UniffiWebSignInState.SIGNED_IN), code = "K7QM-4XTR") },
    "web_sign_in_check_certificate" to { WebSignIn(signIn = null, code = "K7QM-4XTR", checking = "K7QM-4XTR") },
    "settings_agent_opencode" to { AgentPage("opencode") },
    "settings_agent_claude" to { AgentPage("claude-code") },
    "settings_agent_not_installed" to { AgentPage("deepseek-harness") },
    "plugins" to { PluginsContent(workstation, "claude-code", dispatch = {}, onBack = {}) },
    "plugins_browse" to { PluginsContent(workstation, "claude-code", dispatch = {}, onBack = {}, startOnBrowse = true) },
    "plugins_no_marketplace" to {
        PluginsContent(workstation.copy(plugins = listOf(DesignFixtures.claudePluginsEmpty)), "claude-code", dispatch = {}, onBack = {})
    },
    "mcp" to { McpContent(workstation, "claude-code", dispatch = {}, onBack = {}) },
    "permission_rules" to { PermissionRulesContent(workstation, "opencode", dispatch = {}, onBack = {}) },
    "permission_rules_empty" to {
        PermissionRulesContent(
            workstation.copy(permissionRules = listOf(UniffiAgentPermissionRules("opencode", emptyList(), error = null, busy = emptyList()))),
            "opencode", dispatch = {}, onBack = {},
        )
    },
    "mcp_add" to { McpContent(workstation, "claude-code", dispatch = {}, onBack = {}, startAdding = AddView.Form) },
    "mcp_import" to {
        McpContent(
            workstation, "claude-code", dispatch = {}, onBack = {}, startAdding = AddView.Json,
            pasted = """{"mcpServers": {
  "sentry": {"type": "http", "url": "https://mcp.sentry.dev/mcp", "headers": {"Authorization": "Bearer sntrys_x"}},
  "filesystem": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/home/me/code"]},
  "old-ws": {"type": "websocket", "url": "wss://x.example"}
}}""",
            parse = { DesignFixtures.mcpImport },
        )
    },
    "plugins_opencode" to { PluginsContent(workstation, "opencode", dispatch = {}, onBack = {}) },
    "providers_opencode" to { ProvidersContent(workstation, "opencode", status = null, dispatch = {}, onBack = {}) },
    "providers_opencode_open" to { ProvidersContent(workstation, "opencode", status = null, dispatch = {}, onBack = {}, openProfile = "home-gateway") },
    "providers_claude_empty" to { ProvidersContent(workstation, "claude-code", status = null, dispatch = {}, onBack = {}) },
    "providers_edit" to {
        ProvidersContent(workstation, "opencode", status = null, dispatch = {}, onBack = {}, startEditing = ProviderEditor.Existing("home-gateway"), validBaseUrl = { true })
    },
    "providers_add" to { ProvidersContent(workstation, "claude-code", status = null, dispatch = {}, onBack = {}, startEditing = ProviderEditor.New, validBaseUrl = { true }) },
    "accounts_picker" to { ProvidersContent(workstation, "opencode", status = null, dispatch = {}, onBack = {}, startAccounts = AccountsStep.Picker) },
    "accounts_connect_copilot" to {
        ProvidersContent(workstation, "opencode", status = null, dispatch = {}, onBack = {}, startAccounts = AccountsStep.Connect("github-copilot"))
    },
    "accounts_sign_in_device" to {
        val held = DesignFixtures.opencodeAccounts.copy(signIn = DesignFixtures.deviceSignIn)
        ProvidersContent(workstation.copy(accounts = listOf(held)), "opencode", status = null, dispatch = {}, onBack = {})
    },
    "accounts_sign_in_paste_back" to {
        val held = DesignFixtures.opencodeAccounts.copy(signIn = DesignFixtures.pasteBackSignIn)
        ProvidersContent(workstation.copy(accounts = listOf(held)), "opencode", status = null, dispatch = {}, onBack = {})
    },
    "settings_appearance" to { AppearancePage(settings, {}, {}) },
    "settings_notifications" to { NotificationsPage(settings, {}, {}) },
    "settings_connection" to { ConnectionPage(settings, serviceForeground = true, dispatch = {}, onBack = {}) },
    "settings_messages" to { MessagesPage(settings, quickPrompts, {}, {}) },
    "settings_uploads" to { UploadsPage(settings, {}, {}) },
    "settings_uploads_blossom" to {
        UploadsPage(settings.copy(blossomServer = "https://blossom.example.com", maxUploadBytes = 26_214_400uL), {}, {})
    },
    "settings_backup_off" to { BackupPage(settings.backup, torOn = true, now = NOW, dispatch = {}, onBack = {}) },
    "settings_backup_on" to {
        BackupPage(
            UniffiBackupView(relay = "wss://relay.example.org", savedAt = (NOW - 3 * 60_000).toULong(), machines = 3u, status = UniffiBackupStatus.Idle),
            torOn = false, now = NOW, dispatch = {}, onBack = {},
        )
    },
    "settings_backup_failed" to {
        BackupPage(
            UniffiBackupView(
                relay = "wss://relay.example.org",
                savedAt = (NOW - 26 * 3_600_000).toULong(),
                machines = 3u,
                status = UniffiBackupStatus.Failed("The relay did not take the backup: blocked: auth required"),
            ),
            torOn = false, now = NOW, dispatch = {}, onBack = {},
        )
    },
    "settings_account_key" to { AccountPage(workstation.npub, signerLabel = null, onLogOut = {}, onBack = {}, requireUnlock = true, unlockAvailable = true, onRequireUnlock = {}, revealKey = { null }) },
    "restore" to { RestoreContent(settings.backup, torOn = false, dispatch = {}, onDone = {}, now = NOW) },
    "restore_on" to {
        RestoreContent(
            UniffiBackupView(relay = "wss://relay.example.org", savedAt = (NOW - 2 * 3_600_000).toULong(), machines = 2u, status = UniffiBackupStatus.Idle),
            torOn = false, dispatch = {}, onDone = {}, now = NOW,
        )
    },
    // Every look of the kit's field: label, placeholder, help, error, several
    // lines, and a filled secret, masked whole.
    "fields" to {
        Page("Fields", onBack = {}) {
            Field("My gateway", {}, label = "Name")
            Field("", {}, label = "Base URL", placeholder = "https://api.example.com", mono = true)
            Field("ws://relay.example.com", {}, supporting = "Use wss://, or ws:// to a .onion address", isError = true, mono = true)
            Field("-y\n@modelcontextprotocol/server-filesystem", {}, label = "Arguments, one per line", mono = true, singleLine = false)
            Field("sk-live-0123456789", {}, label = "API token", secret = true)
        }
    },
    "logs" to {
        LogsContent(
            lines = listOf(
                "09-27 18:02:11.201 I/codedeck(4312): Core::new: tor=false proxy=Some(\"127.0.0.1:9050\")",
                "09-27 18:02:11.480 I/codedeck(4312): relays: [\"wss://relay.example.org\"]",
                "09-27 18:02:12.004 D/codedeck(4312): connection_changed: status=Connected",
                "09-27 18:02:40.771 W/codedeck(4312): relay wss://nostr.home.lan:4869 silent for 75 s, dropping it",
                "09-27 18:03:02.118 E/codedeck(4312): publish rejected: blocked: not allowed",
            ),
            onRefresh = {},
            onCopy = {},
            onBack = {},
        )
    },
)

private val claudeLook = AgentLook.of("Claude Code", DesignFixtures.claudeStyle, "plan")
private val opencodeLook = AgentLook.of("OpenCode", DesignFixtures.opencodeStyle, "build")
private val deepseekLook = AgentLook.of("DeepSeek Harness", DesignFixtures.deepseekStyle, "ask")
private val qwenLook = AgentLook.of("Qwen Code", DesignFixtures.qwenStyle, "plan")

/** [content] drawn as a session of the agent [look] belongs to. */
/** The terminal on the workstation, as the core shows it. */
private fun attached(
    term: String? = "t1",
    writer: Boolean = true,
    refusal: UniffiTerminalRefusal? = null,
    ended: UniffiTerminalEnded? = null,
) = UniffiAttachedTerminal(
    machine = workstation.pubkeyHex, term = term, openId = "o1", shell = "/bin/bash", writer = writer,
    cols = 80u, rows = 24u, expectedOffset = 0u, waitingInput = ByteArray(0), refusal = refusal, ended = ended,
)

/** A bash the Pixel 8a opened twelve minutes ago. */
private val bashTerminal = UniffiTerminalInfo("t1", "/bin/bash", (NOW - 12 * 60_000).toULong(), "3f9a1c0e", "Pixel 8a", "3f9a1c0e", 80u, 24u)

/**
 * A terminal page, the emulator standing in as a few lines of a shell, laid
 * out as the real host lays it out: the extra-keys row under it for the writer.
 */
@Composable
private fun Terminal(attached: UniffiAttachedTerminal, ctrl: Boolean = false) = TerminalContent(
    attached = attached, onBack = {}, onTakeOver = {}, onClose = {},
    emulator = { a ->
        Column(Modifier.fillMaxSize()) {
            Text(
                "me@workstation:~/codedeck-plus$ git status\nOn branch master\nnothing to commit, working tree clean\nme@workstation:~/codedeck-plus$ ",
                color = Tokens.Text, fontFamily = Tokens.FontMono, fontSize = Tokens.TextSm,
                modifier = Modifier.weight(1f),
            )
            if (a.writer) ExtraKeysRow(ctrl = ctrl, alt = false, onKey = {})
        }
    },
)

/** One agent's page on the workstation. */
@Composable
private fun AgentPage(agent: String) = AgentSettingsContent(
    machine = workstation, agentId = agent, credentialsStatus = null, dispatch = {}, onBack = {},
    onOpenProviders = {}, onOpenPlugins = {}, onOpenMcp = {}, onOpenPermissionRules = {},
)

/** Signing a browser in to the workstation's web page. */
@Composable
private fun WebSignIn(signIn: UniffiWebSignIn?, code: String, browsers: List<UniffiWebBrowser>? = signedInBrowsers, checking: String? = null) = WebSignInContent(
    signIn = signIn, noAnswer = false, notice = null, code = code, onCodeChange = {}, onSend = {}, onScan = {},
    browsers = browsers, ownNpub = workstation.npub, now = NOW, onSignOut = {}, onBack = {},
    checking = checking, fingerprint = workstation.directCertSha256, onConfirm = {}, onCancel = {},
)

/** Two browsers on the workstation's page: one this identity signed in, one another identity did. */
private val signedInBrowsers = listOf(
    UniffiWebBrowser(
        "0123456789abcdef", workstation.npub, (NOW - 3 * 86_400_000).toULong(), (NOW - 4 * 60_000).toULong(), (NOW + 27 * 86_400_000).toULong(),
        "192.168.1.20", "Mozilla/5.0 (X11; Linux x86_64; rv:131.0) Gecko/20100101 Firefox/131.0",
    ),
    UniffiWebBrowser(
        "fedcba9876543210", "npub1q8zy7gyw0l9fh2qkj6x4wlcw5h6xyq9d0k3e8w2yv3m5l6n7p8r9s0tuvx", (NOW - 86_400_000).toULong(), (NOW - 2 * 3_600_000).toULong(),
        (NOW + 29 * 86_400_000).toULong(), "10.8.0.6", "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15",
    ),
)

@Composable
private fun Styled(look: AgentLook, content: @Composable () -> Unit) =
    CompositionLocalProvider(LocalAgentLook provides look, content = content)

/** A session nobody has written in yet: the agent's logo over the line it opened with, and the composer. */
@Composable
private fun NewSession(look: AgentLook, options: SessionOptions, version: String) = Styled(look) {
    Column(Modifier.background(Tokens.Bg)) {
        SessionTopBar(title = "New session", workspace = "/home/me/code/codedeck-plus", sessionState = "idle", onBack = {}, trailing = { ContextRing(0.0) {} })
        TranscriptList(
            displayEntries = listOf(DisplayEntry.Status(1, version)), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
            syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = false,
            activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.weight(1f),
        )
        Composer(
            draft = TextFieldState(""), placeholder = "Message…", canAttach = true, uploading = false,
            canSend = false, onStop = null, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
            options = { SessionOptionsChip(options) {} },
            mode = { SessionModeChip(options, look.modeColor) {} },
        )
    }
}

/** A session waiting on [card]: the card in the transcript, and the
 *  approval dock in the composer's place — or, [hidden], the composer with
 *  the line that brings the dock back. */
/** A session with messages queued behind its turn ([running]) or held after
 *  a stop, and — while it runs — a new one typed with Queue beside Send. */
@Composable
private fun QueuedSession(running: Boolean) = Styled(claudeLook) {
    val queued = listOf(
        UniffiQueuedInput("q1", "Then run the whole test suite and fix whatever the reconnect change broke on the way"),
        UniffiQueuedInput("q2", "Open a PR"),
    )
    Column(Modifier.background(Tokens.Bg)) {
        SessionTopBar(
            title = "Fix the flaky reconnect test", workspace = "/home/me/code/codedeck-plus",
            sessionState = if (running) "running" else "idle", onBack = {}, trailing = { ContextRing(42.0) {} },
        )
        TranscriptList(
            displayEntries = DesignFixtures.transcript().take(5), outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
            syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = running,
            activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.weight(1f),
        )
        QueuedStrip(queued, running = running, onSendNow = {}, onRemove = {})
        Composer(
            draft = TextFieldState(if (running) "and update the changelog" else ""), placeholder = "Message…", canAttach = true,
            uploading = false, canSend = running, onStop = if (running) { {} } else null, onAttachPhoto = {}, onAttachFile = {},
            onDictate = {}, onSend = {}, onQueue = if (running) { {} } else null,
            options = { SessionOptionsChip(DesignFixtures.claudeOptions) {} },
            mode = { SessionModeChip(DesignFixtures.claudeOptions, claudeLook.modeColor) {} },
        )
    }
}

@Composable
private fun DockedSession(card: DisplayEntry, before: DisplayEntry? = null, hidden: Boolean = false) = Styled(claudeLook) {
    val entries = listOfNotNull(before, card)
    val state = if (card is DisplayEntry.Question) "waiting_question" else "waiting_permission"
    val pending = (card as? DisplayEntry.PermissionRequest)?.let {
        PendingPermissionSummary(it.requestId, it.toolName, it.title, it.description, it.options, it.reason, it.hook, it.hookPlugin)
    }
    val dock = dockedCardOf(entries, emptySet(), pending, state)!!
    Column(Modifier.background(Tokens.Bg)) {
        SessionTopBar(
            title = "Port the reducer", workspace = "/home/me/code/codedeck-plus", sessionState = state, onBack = {},
            trailing = { ContextRing(42.0) {} },
        )
        TranscriptList(
            displayEntries = entries, outboxItems = emptyList(), machine = workstation.pubkeyHex, sessionId = "s1",
            syncState = "idle", contiguous = true, respondedCards = emptySet(), planApprovalChoices = emptyMap(), running = false,
            activity = null, canStopTasks = false, dispatch = {}, modifier = Modifier.weight(1f),
            dockedCard = if (hidden) null else dock.requestId,
        )
        if (hidden) {
            DockReturnBar(dock) {}
            Composer(
                draft = TextFieldState(""), placeholder = "Message…", canAttach = true, uploading = false,
                canSend = false, onStop = null, onAttachPhoto = {}, onAttachFile = {}, onDictate = {}, onSend = {},
                options = { SessionOptionsChip(DesignFixtures.claudeOptions) {} },
                mode = { SessionModeChip(DesignFixtures.claudeOptions, claudeLook.modeColor) {} },
            )
        } else {
            ApprovalDock(dock, onPermission = {}, onAnswer = { _, _, _ -> }, onPlan = { _, _ -> }, onWriteInstead = if (dock is DockCard.Question) null else { {} })
        }
    }
}

private fun Paparazzi.page(name: String) = snapshot { CodeDeckTheme { pages.getValue(name)() } }

/** The pages on a phone: what fits on one screen. */
class DesignSnapshotTest {
    @get:Rule
    val paparazzi = Paparazzi(
        // What a 360x740 dp phone leaves between its status and navigation
        // bars (the app pads for both): 360x680 dp.
        deviceConfig = DeviceConfig.PIXEL_6.copy(softButtons = false, screenWidth = 1080, screenHeight = 2040, density = Density.XXHIGH),
        showSystemUi = false,
    )

    @Test fun home() = paparazzi.page("home")
    @Test fun home_inbox_done() = paparazzi.page("home_inbox_done")
    @Test fun home_nothing_paired() = paparazzi.page("home_nothing_paired")
    @Test fun session() = paparazzi.page("session")
    @Test fun session_composer_opencode() = paparazzi.page("session_composer_opencode")
    @Test fun session_queued() = paparazzi.page("session_queued")
    @Test fun session_held() = paparazzi.page("session_held")
    @Test fun session_options_persona() = paparazzi.page("session_options_persona")
    @Test fun session_new_claude() = paparazzi.page("session_new_claude")
    @Test fun session_new_opencode() = paparazzi.page("session_new_opencode")
    @Test fun session_new_deepseek() = paparazzi.page("session_new_deepseek")
    @Test fun session_new_qwen() = paparazzi.page("session_new_qwen")
    @Test fun transcript_qwen() = paparazzi.page("transcript_qwen")
    @Test fun transcript_opencode() = paparazzi.page("transcript_opencode")
    @Test fun session_options() = paparazzi.page("session_options")
    @Test fun session_options_more() = paparazzi.page("session_options_more")
    @Test fun session_options_effort() = paparazzi.page("session_options_effort")
    @Test fun session_context() = paparazzi.page("session_context")
    @Test fun session_commands() = paparazzi.page("session_commands")
    @Test fun session_dock_permission() = paparazzi.page("session_dock_permission")
    @Test fun session_dock_hook() = paparazzi.page("session_dock_hook")
    @Test fun session_dock_question() = paparazzi.page("session_dock_question")
    @Test fun session_dock_plan() = paparazzi.page("session_dock_plan")
    @Test fun session_dock_hidden() = paparazzi.page("session_dock_hidden")
    @Test fun transcript() = paparazzi.page("transcript")
    @Test fun transcript_plan() = paparazzi.page("transcript_plan")
    @Test fun transcript_cards() = paparazzi.page("transcript_cards")
    @Test fun transcript_long() = paparazzi.page("transcript_long")
    @Test fun new_session() = paparazzi.page("new_session")
    @Test fun new_session_opencode() = paparazzi.page("new_session_opencode")
    @Test fun new_session_install() = paparazzi.page("new_session_install")
    @Test fun pairing() = paparazzi.page("pairing")
    @Test fun settings() = paparazzi.page("settings")
    @Test fun settings_machine_update_needed() = paparazzi.page("settings_machine_update_needed")
    @Test fun terminal_opening() = paparazzi.page("terminal_opening")
    @Test fun terminal_refused() = paparazzi.page("terminal_refused")
    @Test fun terminal_ended() = paparazzi.page("terminal_ended")
    @Test fun terminal_watching() = paparazzi.page("terminal_watching")
    @Test fun terminal_running_ctrl() = paparazzi.page("terminal_running_ctrl")
    @Test fun terminal_locked() = paparazzi.page("terminal_locked")
    @Test fun terminal_locked_unavailable() = paparazzi.page("terminal_locked_unavailable")
    @Test fun session_options_terminal() = paparazzi.page("session_options_terminal")
    @Test fun machine_terminals() = paparazzi.page("machine_terminals")
    @Test fun web_sign_in() = paparazzi.page("web_sign_in")
    @Test fun web_sign_in_asking() = paparazzi.page("web_sign_in_asking")
    @Test fun web_sign_in_none() = paparazzi.page("web_sign_in_none")
    @Test fun web_sign_in_sending() = paparazzi.page("web_sign_in_sending")
    @Test fun web_sign_in_not_matched() = paparazzi.page("web_sign_in_not_matched")
    @Test fun web_sign_in_signed_in() = paparazzi.page("web_sign_in_signed_in")
    @Test fun web_sign_in_check_certificate() = paparazzi.page("web_sign_in_check_certificate")
    @Test fun settings_agent_opencode() = paparazzi.page("settings_agent_opencode")
    @Test fun settings_agent_claude() = paparazzi.page("settings_agent_claude")
    @Test fun settings_agent_not_installed() = paparazzi.page("settings_agent_not_installed")
    @Test fun plugins() = paparazzi.page("plugins")
    @Test fun plugins_browse() = paparazzi.page("plugins_browse")
    @Test fun plugins_no_marketplace() = paparazzi.page("plugins_no_marketplace")
    @Test fun plugins_opencode() = paparazzi.page("plugins_opencode")
    @Test fun mcp() = paparazzi.page("mcp")
    @Test fun permission_rules() = paparazzi.page("permission_rules")
    @Test fun permission_rules_empty() = paparazzi.page("permission_rules_empty")
    @Test fun mcp_add() = paparazzi.page("mcp_add")
    @Test fun mcp_import() = paparazzi.page("mcp_import")
    @Test fun providers_opencode() = paparazzi.page("providers_opencode")
    @Test fun providers_opencode_open() = paparazzi.page("providers_opencode_open")
    @Test fun providers_claude_empty() = paparazzi.page("providers_claude_empty")
    @Test fun providers_edit() = paparazzi.page("providers_edit")
    @Test fun providers_add() = paparazzi.page("providers_add")
    @Test fun accounts_picker() = paparazzi.page("accounts_picker")
    @Test fun accounts_connect_copilot() = paparazzi.page("accounts_connect_copilot")
    @Test fun accounts_sign_in_device() = paparazzi.page("accounts_sign_in_device")
    @Test fun accounts_sign_in_paste_back() = paparazzi.page("accounts_sign_in_paste_back")
    @Test fun session_options_models() = paparazzi.page("session_options_models")
    @Test fun session_options_mcp() = paparazzi.page("session_options_mcp")
    @Test fun settings_appearance() = paparazzi.page("settings_appearance")
    @Test fun settings_notifications() = paparazzi.page("settings_notifications")
    @Test fun settings_connection() = paparazzi.page("settings_connection")
    @Test fun settings_uploads() = paparazzi.page("settings_uploads")
    @Test fun settings_uploads_blossom() = paparazzi.page("settings_uploads_blossom")
    @Test fun settings_backup_off() = paparazzi.page("settings_backup_off")
    @Test fun settings_backup_on() = paparazzi.page("settings_backup_on")
    @Test fun settings_backup_failed() = paparazzi.page("settings_backup_failed")
    @Test fun settings_account_key() = paparazzi.page("settings_account_key")
    @Test fun restore() = paparazzi.page("restore")
    @Test fun restore_on() = paparazzi.page("restore_on")
    @Test fun logs() = paparazzi.page("logs")
    @Test fun fields() = paparazzi.page("fields")
}

/** The long pages whole, on a very tall screen, to see everything below the fold. */
class DesignFullPageSnapshotTest {
    @get:Rule
    val paparazzi = Paparazzi(
        deviceConfig = DeviceConfig.PIXEL_6.copy(softButtons = false, screenWidth = 1080, screenHeight = 5400, density = Density.XXHIGH),
        showSystemUi = false,
    )

    @Test fun new_session() = paparazzi.page("new_session")
    @Test fun pairing() = paparazzi.page("pairing")
    @Test fun settings() = paparazzi.page("settings")
    @Test fun settings_machine() = paparazzi.page("settings_machine")
    @Test fun plugins() = paparazzi.page("plugins")
    @Test fun settings_messages() = paparazzi.page("settings_messages")
    @Test fun web_sign_in() = paparazzi.page("web_sign_in")
}
