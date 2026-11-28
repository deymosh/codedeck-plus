package com.codedeck.plus.ui.transcript.rows

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.DriveFileMove
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.Build
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Checklist
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.Language
import androidx.compose.material.icons.outlined.Psychology
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.SmartToy
import androidx.compose.material.icons.outlined.SubdirectoryArrowRight
import androidx.compose.material.icons.outlined.SwapHoriz
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.components.DiffStat
import com.codedeck.plus.ui.components.ThinkingGlyph
import com.codedeck.plus.ui.components.pulsingAlpha
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.DisplayEntry
import com.codedeck.plus.ui.transcript.ToolStep
import androidx.compose.foundation.layout.width
import androidx.compose.ui.text.style.TextAlign
import com.codedeck.plus.ui.components.AgentLook
import com.codedeck.plus.ui.components.LocalAgentLook
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.mutableLongStateOf
import kotlinx.coroutines.delay
import androidx.compose.ui.layout.AlignmentLine
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.Layout
import com.codedeck.plus.ui.transcript.workingCounterText
import com.codedeck.plus.ui.transcript.resultSummary

/** The icon a tool kind is drawn with, in rows and in the sheet. */
internal fun toolKindIcon(kind: String): ImageVector = when (kind) {
    "read" -> Icons.Outlined.Visibility
    "edit" -> Icons.Outlined.Description
    "delete" -> Icons.Outlined.Delete
    "move" -> Icons.AutoMirrored.Outlined.DriveFileMove
    "search" -> Icons.Outlined.Search
    "execute" -> Icons.Outlined.Terminal
    "think" -> Icons.Outlined.Checklist
    "fetch" -> Icons.Outlined.Language
    "switch_mode" -> Icons.Outlined.SwapHoriz
    "agent" -> Icons.Outlined.SmartToy
    else -> Icons.Outlined.Build
}

internal fun stepIcon(step: ToolStep): ImageVector = when (step) {
    is ToolStep.Call -> toolKindIcon(step.toolKind)
    is ToolStep.Thinking -> Icons.Outlined.Psychology
    is ToolStep.Text -> Icons.Outlined.ChatBubbleOutline
    is ToolStep.Result -> Icons.Outlined.SubdirectoryArrowRight
}

/** A verb followed by what it acted on, in the monospace face when that is
 *  code ([mono]): "Ran" + "npm test". */
internal fun verbAndSubject(verb: String, subject: String?, suffix: String = "", mono: Boolean = true): AnnotatedString = buildAnnotatedString {
    append(verb)
    if (!subject.isNullOrBlank()) {
        append(" ")
        if (mono) withStyle(SpanStyle(fontFamily = Tokens.FontMono, fontSize = Tokens.TextSm)) { append(subject) } else append(subject)
    }
    append(suffix)
}

/**
 * How long a step took, as a line says it: "2.4s", "1m 5s", "1h 2m". Null
 * under a second — a quick step's time says nothing, and steps an agent
 * replays from its history all carry one moment, which reads as no time.
 */
internal fun durationLabel(ms: Long?): String? {
    if (ms == null || ms < 1_000) return null
    val secs = ms / 1_000
    return when {
        // Tenths cut, not rounded: 59.96 s must not read as "60.0s".
        secs < 60 -> "$secs.${(ms % 1_000) / 100}s"
        secs < 3_600 -> if (secs % 60 == 0L) "${secs / 60}m" else "${secs / 60}m ${secs % 60}s"
        else -> if (secs / 60 % 60 == 0L) "${secs / 3_600}h" else "${secs / 3_600}h ${secs / 60 % 60}m"
    }
}

/** A call's title is prose, not code, for a sub-agent's task or a plan. */
internal val ToolStep.Call.proseTitle: Boolean get() = toolKind == "agent" || toolKind == "think"

/**
 * A run of tool activity as one quiet line of the conversation: what it
 * did ("Ran 3 commands, read a file", or "Ran" and the command), how many
 * calls failed, the lines it changed, how long it took ([durationLabel]),
 * and a chevron — the details open in
 * a sheet. While [live] and a call is still waiting on its result, the
 * running glyph leads the line; otherwise the agent's own glyph for what the
 * group did, when its style has one ([AgentLook.glyphFor]). A lone call
 * that finished has, for an agent whose CLI writes one, its result's line
 * under it after the agent's mark ([AgentLook.resultMark]).
 */
@Composable
fun ToolGroupRow(group: DisplayEntry.ToolGroup, live: Boolean, onOpen: () -> Unit) {
    val look = LocalAgentLook.current
    val calls = group.steps.filterIsInstance<ToolStep.Call>()
    val glyph = look.glyphFor(calls.map { it.toolKind })
    val result = look.resultMark?.let { mark -> calls.singleOrNull()?.let(::resultSummary)?.let { mark to it } }
    val row = Modifier
        .fillMaxWidth()
        .heightIn(min = 36.dp)
        .clickable(onClick = onOpen)
        .padding(horizontal = Tokens.Space1, vertical = Tokens.Space1)
    if (result == null) {
        GroupLine(group, live, glyph, row)
        return
    }
    val (mark, summary) = result
    Column(row) {
        GroupLine(group, live, glyph, Modifier.fillMaxWidth())
        // Under the line's text: past the glyph's column and the gap.
        Row(Modifier.padding(start = 24.dp, top = 2.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(mark, color = Tokens.TextDim, fontSize = Tokens.TextSm, fontFamily = Tokens.FontMono)
            Text(
                summary,
                color = if (calls.single().failed) Tokens.Danger else Tokens.TextMuted,
                fontSize = Tokens.TextSm,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** [ToolGroupRow]'s own line: the glyph (or the running spinner), what the
 *  group did, what failed, the lines it changed, its time, and the
 *  chevron. */
@Composable
private fun GroupLine(group: DisplayEntry.ToolGroup, live: Boolean, glyph: String?, modifier: Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (live && group.runningCall != null) {
            ThinkingGlyph(color = Tokens.TextMuted, fontSize = Tokens.TextSm)
        } else if (glyph != null) {
            Text(
                glyph,
                color = Tokens.TextMuted,
                fontSize = Tokens.TextSm,
                fontFamily = Tokens.FontMono,
                textAlign = TextAlign.Center,
                maxLines = 1,
                modifier = Modifier.width(18.dp),
            )
        }
        val duration = durationLabel(group.durationMs)
        TextThenAside(
            text = {
                Text(
                    verbAndSubject(group.summary, group.subject),
                    color = Tokens.TextMuted,
                    fontSize = Tokens.TextMd,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            },
            aside = duration?.let { { Text(it, color = Tokens.TextDim, fontSize = Tokens.TextSm, maxLines = 1) } },
            modifier = Modifier.weight(1f, fill = false),
        )
        if (group.failed > 0) {
            Text(
                if (group.subject != null) "failed" else "${group.failed} failed",
                color = Tokens.Danger,
                fontSize = Tokens.TextSm,
                maxLines = 1,
            )
        }
        if (group.added + group.removed > 0) DiffStat(group.added, group.removed)
        Icon(
            Icons.AutoMirrored.Outlined.KeyboardArrowRight,
            contentDescription = "Show details",
            tint = Tokens.TextDim,
            modifier = Modifier.size(18.dp),
        )
    }
}

/**
 * [text] with [aside] after it on its baseline, while both fit: on a line
 * too narrow for both, the aside goes and the text keeps the room — what a
 * group did matters more than how long it took.
 */
@Composable
private fun TextThenAside(text: @Composable () -> Unit, aside: (@Composable () -> Unit)?, modifier: Modifier = Modifier) {
    Layout(contents = listOf(text, aside ?: {}), modifier = modifier) { (texts, asides), constraints ->
        val loose = constraints.copy(minWidth = 0)
        val gap = 6.dp.roundToPx()
        val textMeasurable = texts.single()
        val asidePlaced = asides.firstOrNull()?.measure(loose)?.takeIf {
            textMeasurable.maxIntrinsicWidth(constraints.maxHeight) + gap + it.width <= constraints.maxWidth
        }
        val room = if (asidePlaced == null) constraints.maxWidth else constraints.maxWidth - gap - asidePlaced.width
        val textPlaced = textMeasurable.measure(loose.copy(maxWidth = room))
        val height = maxOf(textPlaced.height, asidePlaced?.height ?: 0)
        val width = textPlaced.width + (asidePlaced?.let { gap + it.width } ?: 0)
        layout(width, height) {
            val baseline = textPlaced[FirstBaseline]
            val textY = (height - textPlaced.height) / 2
            textPlaced.placeRelative(0, textY)
            asidePlaced?.let {
                val y = if (baseline != AlignmentLine.Unspecified && it[FirstBaseline] != AlignmentLine.Unspecified) {
                    textY + baseline - it[FirstBaseline]
                } else {
                    (height - it.height) / 2
                }
                it.placeRelative(textPlaced.width + gap, y)
            }
        }
    }
}

/**
 * What the agent is doing right now, as the conversation's last line: the
 * call it waits on ("Running" + its command) when the last row is tool
 * activity, else "Thinking". Null when there is nothing to say beyond
 * that the turn runs.
 */
fun activityOf(entries: List<DisplayEntry>): ToolStep.Call? =
    (entries.lastOrNull() as? DisplayEntry.ToolGroup)?.runningCall

/**
 * The running turn's line at the end of the transcript: the spinner glyph
 * and what the agent is doing. While it waits on a sub-agent, the line says
 * what that agent was asked, and under it what the agent is doing now. With
 * no call to name, an agent with working words says one of them, picked by
 * [turn] (one word per turn) and worn in its accent, as its CLI does; an
 * agent whose CLI counts the turn ([AgentLook.workingCounter]) gets the time
 * since [turnStartedAt] (epoch ms) and the reply's [tokens] beside it.
 * Tapping it opens the activity it names, when [onOpen] is given.
 */
@Composable
fun ActivityRow(
    call: ToolStep.Call?,
    turn: Long,
    onOpen: (() -> Unit)?,
    turnStartedAt: Long? = null,
    tokens: Long = 0,
    clock: () -> Long = System::currentTimeMillis,
) {
    val look = LocalAgentLook.current
    val counter = if (look.workingCounter && turnStartedAt != null) {
        var now by remember { mutableLongStateOf(clock()) }
        LaunchedEffect(turnStartedAt) {
            while (true) {
                now = clock()
                delay(1_000)
            }
        }
        // The bridge's clock against the phone's: never a negative time.
        workingCounterText(((now - turnStartedAt) / 1_000).coerceAtLeast(0), tokens)
    } else {
        null
    }
    val alpha = pulsingAlpha(min = 0.55f, max = 1f, halfPeriodMs = 900)
    if (call != null && call.toolKind == "agent") {
        Row(
            Modifier
                .fillMaxWidth()
                .heightIn(min = 36.dp)
                .then(if (onOpen != null) Modifier.clickable(onClick = onOpen) else Modifier)
                .padding(horizontal = Tokens.Space1, vertical = Tokens.Space1),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            ThinkingGlyph(fontSize = Tokens.TextMd)
            Column(Modifier.weight(1f)) {
                Text(
                    "${call.activeVerb} ${call.title}",
                    color = Tokens.Text,
                    fontSize = Tokens.TextMd,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.graphicsLayer { this.alpha = alpha },
                )
                Text(
                    agentCurrent(call.children) ?: "Starting",
                    color = Tokens.TextMuted,
                    fontSize = Tokens.TextSm,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            if (onOpen != null) {
                Icon(
                    Icons.AutoMirrored.Outlined.KeyboardArrowRight,
                    contentDescription = "Show details",
                    tint = Tokens.TextDim,
                    modifier = Modifier.size(18.dp),
                )
            }
        }
        return
    }
    Row(
        Modifier
            .fillMaxWidth()
            .heightIn(min = 36.dp)
            .then(if (onOpen != null) Modifier.clickable(onClick = onOpen) else Modifier)
            .padding(horizontal = Tokens.Space1, vertical = Tokens.Space1),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        ThinkingGlyph(fontSize = Tokens.TextMd)
        Text(
            // A title cut short already ends in an ellipsis.
            if (call != null) verbAndSubject(call.activeVerb, call.title, if (call.title.endsWith("…")) "" else "…", mono = !call.proseTitle) else AnnotatedString("${look.workingWord(turn) ?: "Thinking"}…"),
            color = if (call == null) look.accent ?: Tokens.Text else Tokens.Text,
            fontSize = Tokens.TextMd,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false).graphicsLayer { this.alpha = alpha },
        )
        counter?.let { Text(it, color = Tokens.TextMuted, fontSize = Tokens.TextSm, maxLines = 1) }
        if (onOpen != null) {
            Icon(
                Icons.AutoMirrored.Outlined.KeyboardArrowRight,
                contentDescription = "Show details",
                tint = Tokens.TextDim,
                modifier = Modifier.size(18.dp),
            )
        }
    }
}
