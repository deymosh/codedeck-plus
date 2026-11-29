package com.codedeck.plus.ui.session

import android.os.SystemClock
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.components.PrimaryButton
import com.codedeck.plus.ui.components.QuietButton
import com.codedeck.plus.ui.components.SecondaryButton
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.DisplayEntry
import com.codedeck.plus.ui.transcript.PendingPermissionSummary
import com.codedeck.plus.ui.transcript.PermissionOption
import com.codedeck.plus.ui.transcript.QuestionView
import com.codedeck.plus.ui.transcript.rows.AskedBecause
import com.codedeck.plus.ui.transcript.rows.PlanApprovalChoices
import com.codedeck.plus.ui.transcript.rows.QuestionAnswerBody

/**
 * The card the session waits on, which the approval dock holds in the
 * composer's place: a permission, the question an ask is on, or a plan.
 */
internal sealed interface DockCard {
    val requestId: String

    /** Which card this is to the dock: a new one re-arms its first moment. */
    val dockKey: String
        get() = when (this) {
            is Question -> "q $requestId#${question.index}"
            is Permission -> "r $requestId"
            is Plan -> "p $requestId"
        }

    data class Permission(val pending: PendingPermissionSummary) : DockCard {
        override val requestId get() = pending.requestId
    }

    /** [question] of [ask], the first not yet answered. */
    data class Question(val ask: DisplayEntry.Question, val question: QuestionView) : DockCard {
        override val requestId get() = ask.requestId
    }

    data class Plan(val plan: DisplayEntry.PlanApproval) : DockCard {
        override val requestId get() = plan.requestId
    }
}

/**
 * The card the dock holds: the newest one still open, of those the session
 * waits on.
 *
 * - A permission is the core's pending one ([pending]): it may sit inside a
 *   sub-agent's steps, out of sight, so it is never gated on anything else.
 * - A question only while the session waits on one, and only the newest
 *   ask's next unanswered question ([activeQuestionOf]); an older unanswered
 *   card is a stale one.
 * - A plan only while the session waits on an approval (a plan is one, like
 *   a permission), the newest plan not yet answered or responded to.
 *
 * Should two be open at once, the later in the transcript is docked; a
 * permission not among [entries] counts as the latest.
 */
internal fun dockedCardOf(
    entries: List<DisplayEntry>,
    responded: Set<String>,
    pending: PendingPermissionSummary?,
    state: String?,
): DockCard? {
    val candidates = buildList<Pair<Long, DockCard>> {
        if (pending != null) {
            val seq = entries.lastOrNull { it is DisplayEntry.PermissionRequest && it.requestId == pending.requestId }?.seq
            add((seq ?: Long.MAX_VALUE) to DockCard.Permission(pending))
        }
        if (state == "waiting_question") {
            activeQuestionOf(entries, responded)?.let { active ->
                val ask = entries.lastOrNull { it is DisplayEntry.Question && it.requestId == active.requestId } as DisplayEntry.Question?
                val question = ask?.questions?.firstOrNull { it.index == active.index }
                if (ask != null && question != null) add(ask.seq to DockCard.Question(ask, question))
            }
        }
        if (state == "waiting_permission") {
            val plan = entries.lastOrNull {
                it is DisplayEntry.PlanApproval && it.answered == null && it.requestId !in responded
            } as DisplayEntry.PlanApproval?
            if (plan != null) add(plan.seq to DockCard.Plan(plan))
        }
    }
    return candidates.maxByOrNull { it.first }?.second
}

/** What a docked permission asks, in a line: who asks, for which tool. */
internal fun permissionLabel(pending: PendingPermissionSummary): String = when {
    pending.hook != null -> "${pending.hookPlugin ?: "A hook"} asks before ${pending.toolName} runs"
    pending.isSubAgent -> "${pending.agentLabel ?: "Sub-agent"}: ${pending.toolName} needs permission"
    else -> "${pending.toolName} needs permission"
}

/** What a hidden dock waits on, for the line that brings it back. */
internal fun dockLabel(card: DockCard): String = when (card) {
    is DockCard.Permission -> permissionLabel(card.pending)
    is DockCard.Question -> "A question is waiting"
    is DockCard.Plan -> "A plan is waiting for approval"
}

/**
 * The approval dock: while the session waits on the user, this takes the
 * composer's place and holds the card it waits on, with its choices — the
 * transcript's own card then only says what it asks. It grows with what it
 * holds up to under half the window, and what is longer scrolls inside it,
 * the choices staying in reach below.
 *
 * A permission's one-time choices sit on the right, the allowing one the
 * primary; its standing ones ("always") sit apart on the left, quiet, so a
 * slip of the thumb never grants a rule. A plan's or a question's choices
 * are the card's own, answered the same way.
 *
 * [onWriteInstead] hands the place back to the composer (a message to the
 * agent instead of an answer); a question has none, as the composer sends
 * its words as the answer anyway.
 */
@Composable
internal fun ApprovalDock(
    card: DockCard,
    onPermission: (optionId: String) -> Unit,
    onAnswer: (index: Int, selected: List<Int>, text: String?) -> Unit,
    onPlan: (optionId: String, feedback: String?) -> Unit,
    onWriteInstead: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    // A card can dock under a thumb on its way to Send, whose place Allow
    // takes: a tap in the first moment after a card docks does nothing. A
    // card is its kind and request with, for an ask, the question it is on:
    // the next question of an ask comes up where the last was tapped.
    val dockedAt = remember(card.dockKey) { SystemClock.uptimeMillis() }
    val settled = { dockArmed(dockedAt, SystemClock.uptimeMillis()) }
    val respondPermission: (String) -> Unit = { if (settled()) onPermission(it) }
    val answer: (Int, List<Int>, String?) -> Unit = { index, selected, text -> if (settled()) onAnswer(index, selected, text) }
    val respondPlan: (String, String?) -> Unit = { option, feedback -> if (settled()) onPlan(option, feedback) }
    val window = LocalWindowInfo.current.containerSize
    val maxHeight = with(LocalDensity.current) { window.height.toDp() } * 0.45f
    val edge = Tokens.Warn.copy(alpha = 0.7f)
    Column(
        modifier
            .fillMaxWidth()
            .let { if (maxHeight > 0.dp) it.heightIn(max = maxHeight.coerceAtLeast(MIN_DOCK)) else it }
            .background(Tokens.SurfaceRaised)
            // The edge a waiting card carries, along the dock's top.
            .drawBehind { drawLine(edge, Offset(0f, 0f), Offset(size.width, 0f), 1.dp.toPx()) }
            .padding(horizontal = Tokens.Space3, vertical = Tokens.Space2),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                when (card) {
                    is DockCard.Permission -> permissionLabel(card.pending)
                    is DockCard.Question -> questionTitle(card)
                    is DockCard.Plan -> "Approve this plan?"
                },
                color = Tokens.Text,
                fontSize = Tokens.TextMd,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f),
            )
            onWriteInstead?.let { write ->
                TextButton(onClick = write) {
                    Text("Write instead", color = Tokens.TextMuted, fontSize = Tokens.TextXs)
                }
            }
        }
        when (card) {
            is DockCard.Permission -> PermissionDock(card.pending, respondPermission)
            is DockCard.Question -> Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
                Text(
                    card.question.question,
                    color = Tokens.Text,
                    fontSize = Tokens.TextSm,
                    modifier = Modifier.padding(vertical = Tokens.Space1),
                )
                QuestionAnswerBody(
                    question = card.question,
                    onSelect = { answer(card.question.index, it, null) },
                    onTextAnswer = { answer(card.question.index, emptyList(), it) },
                )
            }
            is DockCard.Plan -> Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
                PlanApprovalChoices(card.plan, respondPlan)
            }
        }
    }
}

/** A question's line in the dock: its tag, and where it is in a longer ask. */
private fun questionTitle(card: DockCard.Question): String {
    val count = card.ask.questions.size
    val place = if (count > 1) "Question ${card.ask.questions.indexOf(card.question) + 1} of $count" else null
    return listOfNotNull(place, card.question.header).joinToString(" · ").ifEmpty { "Question" }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun androidx.compose.foundation.layout.ColumnScope.PermissionDock(
    pending: PendingPermissionSummary,
    onRespond: (optionId: String) -> Unit,
) {
    // What the approval is for: the call's subject (the command, the path),
    // three lines of it until tapped, then the agent's words about it.
    var expanded by remember(pending.requestId) { mutableStateOf(false) }
    Column(Modifier.weight(1f, fill = false).verticalScroll(rememberScrollState())) {
        val subject = pending.title.takeIf { it.isNotBlank() }
        if (subject != null) {
            Text(
                subject,
                color = Tokens.TextDim,
                fontFamily = Tokens.FontMono,
                fontSize = Tokens.TextXs,
                maxLines = if (expanded) Int.MAX_VALUE else 3,
                overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().clickable { expanded = !expanded }.padding(vertical = Tokens.Space1),
            )
        }
        pending.description?.takeIf { it.isNotBlank() && it != subject }?.let {
            Text(it, color = Tokens.TextMuted, fontSize = Tokens.TextSm)
        }
        AskedBecause(pending.reason, pending.hook, pending.hookPlugin)
    }
    val (standing, once) = pending.options.partition { it.kind.endsWith("_always") }
    val allow = once.firstOrNull { !it.isReject }
    Row(
        Modifier.fillMaxWidth().padding(top = Tokens.Space2),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        FlowRow(Modifier.weight(1f)) {
            standing.forEach { option -> QuietButton(option.label, { onRespond(option.id) }, danger = option.isReject) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(Tokens.Space2), verticalAlignment = Alignment.CenterVertically) {
            dockOrder(once, allow).forEach { option ->
                if (option == allow) {
                    PrimaryButton(option.label, { onRespond(option.id) })
                } else {
                    SecondaryButton(option.label, { onRespond(option.id) }, danger = option.isReject)
                }
            }
        }
    }
}

/** The one-time choices left to right: refusals, other allows, then the
 *  primary allow last, under the thumb. */
private fun dockOrder(once: List<PermissionOption>, allow: PermissionOption?): List<PermissionOption> =
    once.filter { it.isReject } + once.filter { !it.isReject && it != allow } + listOfNotNull(allow)

/** The line over the composer while the user writes instead of answering:
 *  what still waits, and the way back to the dock. */
@Composable
internal fun DockReturnBar(card: DockCard, onShow: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .background(Tokens.Warn.copy(alpha = 0.12f))
            .padding(start = Tokens.Space3, end = Tokens.Space1),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            dockLabel(card),
            color = Tokens.Text,
            fontSize = Tokens.TextSm,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        TextButton(onClick = onShow) {
            Text("Answer", color = Tokens.Text, fontSize = Tokens.TextSm)
        }
    }
}

/** How long after a card docks its choices start to take taps. */
internal const val DOCK_ARM_MS = 500L

/** Whether a dock shown at [dockedAt] takes a tap at [now] (both uptime ms). */
internal fun dockArmed(dockedAt: Long, now: Long): Boolean = now - dockedAt >= DOCK_ARM_MS

/** The least a dock is given, on a window too short for its share. */
private val MIN_DOCK: Dp = 160.dp
