package com.codedeck.plus.ui.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.minimumInteractiveComponentSize
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextAlign
import kotlinx.coroutines.launch
import com.codedeck.plus.core.LiveReply
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.rows.ActivityBar
import com.codedeck.plus.ui.transcript.rows.ActivityRow
import com.codedeck.plus.ui.transcript.rows.ActivitySheet
import com.codedeck.plus.ui.transcript.rows.TaskRow
import com.codedeck.plus.ui.transcript.rows.ongoing
import com.codedeck.plus.ui.transcript.rows.AgentTextRow
import com.codedeck.plus.ui.transcript.rows.activityOf
import com.codedeck.plus.ui.transcript.rows.DiffRow
import com.codedeck.plus.ui.transcript.rows.ErrorRow
import com.codedeck.plus.ui.transcript.rows.NoticeRow
import com.codedeck.plus.ui.transcript.rows.RevertedRow
import com.codedeck.plus.ui.transcript.rows.OutboxRow
import com.codedeck.plus.ui.transcript.rows.PermissionCard
import com.codedeck.plus.ui.transcript.rows.PlanApprovalCard
import com.codedeck.plus.ui.transcript.rows.QuestionCard
import com.codedeck.plus.ui.transcript.rows.SyncGapRow
import com.codedeck.plus.ui.transcript.rows.StatusRow
import com.codedeck.plus.ui.transcript.rows.Segment
import com.codedeck.plus.ui.transcript.rows.ToolGroupRow
import com.codedeck.plus.ui.transcript.rows.ToolGroupSheet
import com.codedeck.plus.ui.transcript.rows.UserMessageRow
import uniffi.client_ffi.UniffiIntent
import uniffi.client_ffi.UniffiOutboxItem
import com.codedeck.plus.ui.components.LocalAgentLook
import com.codedeck.plus.ui.components.Wordmark

/**
 * The virtualized transcript — port of `TranscriptView.tsx`. `LazyColumn` +
 * [rememberTranscriptPin] replace virtua's `VList` + `useTranscriptPin`;
 * rows come from the already-grouped `displayEntries` (Rust's
 * `presentation::display_entries`, decoded by `DisplayEntries.kt`), followed
 * by the session's uncovered outbox items (CDX-063,
 * [visibleOutboxItems]), plus a sync-gap placeholder while a cycle fills a
 * known gap.
 */
/**
 * Wraps the actual content in `key(sessionId)` — a session switch is a
 * REMOUNT (CDX-086's own fix, mirrored here exactly as
 * `rememberTranscriptPin`'s doc comment describes), so every `remember`
 * below (pin state, expanded groups) resets fresh
 * per session without needing every future caller to remember to wrap this
 * itself.
 */
@Composable
fun TranscriptList(
    displayEntries: List<DisplayEntry>,
    outboxItems: List<UniffiOutboxItem>,
    machine: String,
    sessionId: String,
    syncState: String,
    contiguous: Boolean,
    respondedCards: Set<String>,
    planApprovalChoices: Map<String, String>,
    /** A turn is running: the list ends on what the agent is doing, and a
     *  call still waiting on its result is running, not cut short. */
    running: Boolean,
    /** The plan, sub-agents and background tasks: a line under the list
     *  while any is ongoing, opening the activity sheet. */
    activity: ActivityView?,
    /** The agent stops a background task on request (`supportsTasks`). */
    canStopTasks: Boolean,
    dispatch: (UniffiIntent) -> Unit,
    modifier: Modifier = Modifier,
    /** The replies the agent is still writing (`part` set to each one's
     *  key), shown after the transcript's rows until their entries land. */
    liveReplies: List<DisplayEntry.AgentMessage> = emptyList(),
    /** When the running turn started (epoch ms), for the working line's counter. */
    turnStartedAt: Long? = null,
    /** The replies as they arrive, typed out here instead of [liveReplies].
     *  Read inside the list, so the typing's steps (about 30 a second) and
     *  each arrival recompose the list alone, not the screen around it —
     *  its top bar and the composer being typed in. */
    arrivingReplies: (() -> List<LiveReply>)? = null,
    /** The card the approval dock under the list holds (its request id):
     *  its row here shows what it asks and leaves the answer to the dock. */
    dockedCard: String? = null,
    /** Forking the session from its prompts sheet; null offers no fork. */
    fork: PromptFork? = null,
    /** Reverting the session from its prompts sheet; null offers none. */
    revert: PromptRevert? = null,
) = key(sessionId) {
    val typed = if (arrivingReplies != null) rememberTypedReplies(arrivingReplies()) else liveReplies
    TranscriptListContent(
        displayEntries, typed, outboxItems, machine, sessionId, syncState, contiguous,
        respondedCards, planApprovalChoices, running, activity, canStopTasks, dispatch, modifier, turnStartedAt, dockedCard, fork, revert,
    )
}

/** An open tool-group sheet: the group's seq, the step it opens on (see
 *  [ToolGroupSheet]'s `openAt`) if not its own first page, and whether it
 *  was opened from the activity sheet, which Back then returns to. */
private data class OpenGroup(val seq: Long, val at: List<Long>? = null, val fromActivity: Boolean = false)

/** The prompts sheet is open, on the prompt the reader was in (its key). */
private data class PromptsOpen(val current: String?)

/** A small control floating over the foot of the transcript. */
@Composable
private fun Pill(text: String, onClick: () -> Unit) {
    Text(
        text,
        color = Tokens.Text,
        fontSize = Tokens.TextSm,
        modifier = Modifier
            .minimumInteractiveComponentSize()
            .clip(RoundedCornerShape(Tokens.RadiusPill))
            .background(Tokens.SurfaceRaised)
            .clickable(onClick = onClick)
            .padding(horizontal = Tokens.Space4, vertical = Tokens.Space2),
    )
}

@Composable
private fun TranscriptListContent(
    displayEntries: List<DisplayEntry>,
    liveReplies: List<DisplayEntry.AgentMessage>,
    outboxItems: List<UniffiOutboxItem>,
    machine: String,
    sessionId: String,
    syncState: String,
    contiguous: Boolean,
    respondedCards: Set<String>,
    planApprovalChoices: Map<String, String>,
    running: Boolean,
    activity: ActivityView?,
    canStopTasks: Boolean,
    dispatch: (UniffiIntent) -> Unit,
    modifier: Modifier = Modifier,
    turnStartedAt: Long? = null,
    dockedCard: String? = null,
    fork: PromptFork? = null,
    revert: PromptRevert? = null,
) {
    var expandedGroups by remember(sessionId) { mutableStateOf(setOf<Long>()) }
    // The tool group whose sheet is open, by seq: the sheet reads the group
    // from the live rows, so results landing while it is open show up in it.
    var openGroup by remember(sessionId) { mutableStateOf<OpenGroup?>(null) }
    var activityOpen by remember(sessionId) { mutableStateOf(false) }

    val visibleOutbox = remember(outboxItems, displayEntries, machine, sessionId) {
        visibleOutboxItems(outboxItems, machine, sessionId, displayEntries)
    }
    val showSyncGap = !contiguous && (syncState == "requested" || syncState == "syncing" || syncState == "failed")
    // A long message is several items, one per block, so only what is on
    // screen is composed and laid out.
    val transcriptRows = remember(displayEntries) { listRowsOf(displayEntries) }
    // A live reply whose entry is already in the transcript is that entry:
    // hidden by its part, so the two never show together and the reply never
    // blinks out before its entry is in, whichever of the two arrives first.
    val completedParts = remember(displayEntries) {
        displayEntries.mapNotNullTo(HashSet()) { (it as? DisplayEntry.AgentMessage)?.part }
    }
    val liveRows = remember(liveReplies, completedParts) {
        listRowsOf(liveReplies.filter { it.part !in completedParts })
    }
    val rows = remember(transcriptRows, liveRows) { transcriptRows + liveRows }
    val itemCount = rows.size + visibleOutbox.size + (if (showSyncGap) 1 else 0) + (if (running) 1 else 0)
    // An agent says its name and version as a session starts, before anyone
    // has written a word: a transcript of only such lines is still a new
    // session, which opens on the logo with those lines beneath it.
    val opening = itemCount == rows.size && liveRows.isEmpty() && displayEntries.all { it is DisplayEntry.Status }

    if (opening) {
        val syncing = syncState == "requested" || syncState == "syncing"
        val look = LocalAgentLook.current
        Column(
            modifier.fillMaxSize().padding(Tokens.Space5),
            verticalArrangement = Arrangement.spacedBy(Tokens.Space5, Alignment.CenterVertically),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            // A new session opens on its agent's own logo, as its CLI does,
            // with the lines the agent opened with set close beneath it.
            Column(
                verticalArrangement = Arrangement.spacedBy(Tokens.Space2),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                if (!syncing && look.wordmark.isNotEmpty()) {
                    Wordmark(look.wordmark, look.wordmarkSplit, look.accent ?: Tokens.Text, label = "${look.name} logo")
                }
                displayEntries.forEach { entry ->
                    val text = (entry as DisplayEntry.Status).text
                    if (text.isNotBlank()) Text(text, color = Tokens.TextDim, fontSize = Tokens.TextXs, textAlign = TextAlign.Center)
                }
            }
            Text(
                if (syncing) "Syncing transcript…" else "No transcript yet — send a message to start.",
                color = Tokens.TextMuted,
                fontSize = Tokens.TextSm,
            )
        }
        return
    }

    // Created only once there is something to show (the transcript loads
    // asynchronously, so the first frames of an opened session — or of an
    // activity recreated by a rotation — are empty), and created AT the last
    // row: the list's first frame is already the bottom of the conversation
    // instead of its top followed by a visible scroll down. The pin owner's
    // first positioning finishes the job for a last row taller than the
    // viewport.
    val listState = remember { LazyListState(firstVisibleItemIndex = itemCount - 1) }
    val pin = rememberTranscriptPin(listState, itemCount)
    val scope = rememberCoroutineScope()
    val prompts = remember(rows, showSyncGap, running, visibleOutbox) {
        promptsOf(
            rows,
            itemsBefore = if (showSyncGap) 1 else 0,
            outbox = visibleOutbox.map { it.id to it.text },
            itemsBetween = if (running) 1 else 0,
        )
    }
    var promptsOpen by remember(sessionId) { mutableStateOf<PromptsOpen?>(null) }

    // A reply being typed out grows the list without adding a row, and its
    // markdown is laid out a moment after each step, so no new-entry signal
    // marks it. While one is typing and the user has not scrolled away, any
    // content below the viewport is followed at once, as a terminal does.
    val currentPin by rememberUpdatedState(pin)
    val typing = liveRows.isNotEmpty()
    LaunchedEffect(typing) {
        if (!typing) return@LaunchedEffect
        snapshotFlow { listState.canScrollForward }.collect { behind ->
            if (behind && currentPin.pinned) currentPin.jumpToBottom()
        }
    }

    Column(modifier.fillMaxSize()) {
        Box(Modifier.weight(1f)) {
            LazyColumn(
                state = listState,
                modifier = Modifier.fillMaxSize(),
                contentPadding = PaddingValues(Tokens.Space3),
                verticalArrangement = Arrangement.spacedBy(Tokens.Space2),
            ) {
                if (showSyncGap) {
                    item(key = "sync-gap", contentType = "sync-gap") { SyncGapRow(failed = syncState == "failed") }
                }
                // contentType lets the lazy list reuse a scrolled-off row's
                // composition only for a row of the same kind (a tool group never
                // gets recycled into a Markdown message and vice versa).
                items(rows, key = { it.key }, contentType = { it.contentType }) { row ->
                    val entry = row.entry
                    if (row is ListRow.Block) {
                        when (entry) {
                            is DisplayEntry.AgentMessage -> AgentTextRow(row.text, entry.isPlan, row.segment)
                            is DisplayEntry.UserMessage -> UserMessageRow(row.text, row.segment)
                            else -> {}
                        }
                        return@items
                    }
                    TranscriptRow(
                        item = entry,
                        machine = machine,
                        sessionId = sessionId,
                        live = running,
                        onOpenGroup = { seq -> openGroup = OpenGroup(seq) },
                        expandedOf = { row -> expandKey(row) in expandedGroups },
                        onToggle = { row ->
                            val k = expandKey(row)
                            expandedGroups = if (k in expandedGroups) expandedGroups - k else expandedGroups + k
                        },
                        respondedCards = respondedCards,
                        planChoices = planApprovalChoices,
                        actions = dispatch,
                        dockedCard = dockedCard,
                    )
                }
                if (running) {
                    item(key = "activity", contentType = "activity") {
                        val last = displayEntries.lastOrNull() as? DisplayEntry.ToolGroup
                        val call = activityOf(displayEntries)
                        // A sub-agent at work opens on its own page, with its steps.
                        val at = call?.takeIf { it.toolKind == "agent" }?.let { listOf(it.seq) }
                        // The turn is named by the message that started it.
                        val turn = displayEntries.lastOrNull { it is DisplayEntry.UserMessage }?.seq ?: 0L
                        // Counted only for an agent whose CLI shows the count.
                        val tokens = if (LocalAgentLook.current.workingCounter) turnTokens(displayEntries, liveReplies.filter { it.part !in completedParts }) else 0L
                        ActivityRow(call, turn, onOpen = last?.let { { openGroup = OpenGroup(it.seq, at) } }, turnStartedAt = turnStartedAt, tokens = tokens)
                    }
                }
                items(visibleOutbox, key = { "o${it.id}" }, contentType = { "outbox" }) { item ->
                    OutboxRow(item) { id -> dispatch(UniffiIntent.RetryOutboxItem(machine = machine, id = id)) }
                }
            }
            openGroup?.let { open ->
                (displayEntries.findRow(open.seq) as? DisplayEntry.ToolGroup)?.let { group ->
                    ToolGroupSheet(
                        group,
                        live = running,
                        openAt = open.at,
                        onDismiss = { openGroup = null },
                        onBackOut = if (open.fromActivity) {
                            {
                                openGroup = null
                                activityOpen = true
                            }
                        } else {
                            null
                        },
                    )
                }
            }
            if (activityOpen && activity != null) {
                ActivitySheet(
                    activity = activity,
                    live = running,
                    canStop = canStopTasks,
                    onOpenAgent = { agent ->
                        activityOpen = false
                        openGroup = OpenGroup(agent.groupSeq, listOf(agent.callSeq), fromActivity = true)
                    },
                    onStopTask = { taskId ->
                        dispatch(UniffiIntent.StopTask(machine = machine, sessionId = sessionId, taskId = taskId))
                    },
                    onDismiss = { activityOpen = false },
                )
            }
            // Away from the bottom: the way back to it, and to any prompt —
            // only then, as reading back is when one is looked for.
            if (!pin.pinned) {
                Row(
                    Modifier.align(Alignment.BottomCenter).padding(bottom = Tokens.Space3),
                    horizontalArrangement = Arrangement.spacedBy(Tokens.Space2),
                ) {
                    if (prompts.isNotEmpty()) {
                        Pill("Prompts") {
                            // Read here, not in composition: the list's
                            // position changes every frame of a scroll.
                            promptsOpen = PromptsOpen(currentPrompt(prompts, listState.firstVisibleItemIndex)?.let { prompts[it].key })
                        }
                    }
                    Pill("↓" + if (pin.missedEntries > 0) " ${pin.missedEntries} new" else " Latest", pin.jumpToBottom)
                }
            }
            promptsOpen?.let { open ->
                PromptsSheet(
                    prompts,
                    // By key: the prompts may be read again while it is open.
                    prompts.indexOfFirst { it.key == open.current }.takeIf { it >= 0 },
                    onJump = { prompt ->
                        promptsOpen = null
                        // At once: an eased scroll across a long session
                        // would take its time, and the sheet hides the jump.
                        scope.launch {
                            listState.scrollToItem(prompt.item)
                            // A jump that ends at the bottom follows new
                            // output again, as reaching it by hand does.
                            if (!listState.canScrollForward) pin.jumpToBottom()
                        }
                    },
                    onDismiss = { promptsOpen = null },
                    fork = fork?.let { f ->
                        PromptFork(f.anyPrompt, f.busy) { prompt ->
                            promptsOpen = null
                            f.onFork(prompt)
                        }
                    },
                    revert = revert?.let { r ->
                        PromptRevert(r.busy, r.revertsShell) { prompt ->
                            promptsOpen = null
                            r.onRevert(prompt)
                        }
                    },
                )
            }
        }
        if (activity != null && activity.ongoing()) {
            ActivityBar(activity, live = running, onOpen = { activityOpen = true })
        }
    }
}

/** One item of the transcript list: an entry, or one block of a long message. */
internal sealed interface ListRow {
    val entry: DisplayEntry
    val key: String
    val contentType: Any

    data class Entry(override val entry: DisplayEntry) : ListRow {
        override val key get() = "e${entry.seq}"
        override val contentType: Any get() = entry::class
    }

    /** Block [index] of a message cut by `markdownBlocks`. The first keeps
     *  the entry's own key, so a message that grows past one block keeps its
     *  item (and scroll position) rather than being replaced. */
    data class Block(override val entry: DisplayEntry, val index: Int, val text: String, val segment: Segment) : ListRow {
        override val key get() = if (index == 0) "e${entry.seq}" else "e${entry.seq}.$index"
        override val contentType: Any get() = entry::class
    }
}

/** What keeps a row open across recompositions: its seq, but a revert's own
 *  entry for a fold, whose first seq is its first prompt's (and, nested,
 *  maybe its outer fold's too). */
internal fun expandKey(entry: DisplayEntry): Long =
    if (entry is DisplayEntry.Reverted) -entry.revertSeq else entry.seq

internal fun listRowsOf(entries: List<DisplayEntry>): List<ListRow> = buildList {
    for (entry in entries) {
        val blocks = when (entry) {
            is DisplayEntry.AgentMessage -> entry.blocks
            is DisplayEntry.UserMessage -> entry.blocks
            else -> null
        }
        if (blocks == null || blocks.size == 1) {
            add(ListRow.Entry(entry))
            continue
        }
        blocks.forEachIndexed { i, text ->
            val segment = when (i) {
                0 -> Segment.First
                blocks.lastIndex -> Segment.Last
                else -> Segment.Middle
            }
            add(ListRow.Block(entry, i, text, segment))
        }
    }
}

@Composable
private fun TranscriptRow(
    item: DisplayEntry,
    machine: String,
    sessionId: String,
    live: Boolean,
    /** Opens the tool group keyed by the seq given. */
    onOpenGroup: (Long) -> Unit,
    /** Whether a row (this one, or one folded in it) is open. */
    expandedOf: (DisplayEntry) -> Boolean,
    onToggle: (DisplayEntry) -> Unit,
    respondedCards: Set<String>,
    planChoices: Map<String, String>,
    actions: (UniffiIntent) -> Unit,
    dockedCard: String?,
) {
    when (item) {
        is DisplayEntry.UserMessage -> UserMessageRow(item.text)
        is DisplayEntry.AgentMessage -> AgentTextRow(item.text, item.isPlan)
        is DisplayEntry.ToolGroup -> ToolGroupRow(item, live) { onOpenGroup(item.seq) }
        is DisplayEntry.Diff -> DiffRow(item.path, item.lines, item.truncated, expandedOf(item)) { onToggle(item) }
        is DisplayEntry.Error -> ErrorRow(item.text)
        is DisplayEntry.Status -> StatusRow(item.text)
        is DisplayEntry.Notice -> NoticeRow(item.notice, item.text)
        is DisplayEntry.Task -> TaskRow(item)
        // What a revert took back is history: nothing in it runs or waits on
        // the user any more, and its diffs stay folded.
        is DisplayEntry.Reverted -> RevertedRow(item, expandedOf(item), { onToggle(item) }) {
            for (inner in item.rows) {
                TranscriptRow(
                    item = inner,
                    machine = machine,
                    sessionId = sessionId,
                    live = false,
                    onOpenGroup = onOpenGroup,
                    expandedOf = expandedOf,
                    onToggle = onToggle,
                    respondedCards = respondedCards,
                    planChoices = planChoices,
                    actions = actions,
                    dockedCard = null,
                )
            }
        }
        is DisplayEntry.PlanApproval -> PlanApprovalCard(
            item = item,
            machine = machine,
            sessionId = sessionId,
            responded = respondedCards.contains(item.requestId),
            choice = planChoices[item.requestId],
            actions = actions,
            docked = item.requestId == dockedCard,
        )
        is DisplayEntry.Question -> QuestionCard(
            item = item,
            machine = machine,
            sessionId = sessionId,
            respondedCards = respondedCards,
            actions = actions,
            docked = item.requestId == dockedCard,
        )
        is DisplayEntry.PermissionRequest -> PermissionCard(
            item = item,
            machine = machine,
            sessionId = sessionId,
            responded = respondedCards.contains(item.requestId),
            actions = actions,
            docked = item.requestId == dockedCard,
        )
    }
}
