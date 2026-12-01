package com.codedeck.plus.ui.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.CallSplit
import androidx.compose.material.icons.automirrored.outlined.Undo
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.components.ConfirmDialog
import com.codedeck.plus.ui.components.DeckSheet
import com.codedeck.plus.ui.components.IconAction
import com.codedeck.plus.ui.components.Note
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.rows.SheetHeader

/** A prompt the user sent: its key in the transcript list (`e<seq>` for an
 *  entry, `o<id>` for a send not yet in the transcript), its text on one
 *  line, and the list item it starts at; for one in the transcript, its seq
 *  and its whole text (what a fork puts back in the composer). */
data class PromptMark(val key: String, val text: String, val item: Int, val seq: Long? = null, val full: String = text)

/**
 * Forking the session from its prompts sheet: a new session that holds the
 * conversation before the prompt, with the prompt back in its composer.
 * [anyPrompt] is the agent's `supportsFork`; without it only the first
 * prompt can be forked (a fresh start). [busy] holds every fork back: the
 * machine refuses one while the turn runs.
 */
class PromptFork(val anyPrompt: Boolean, val busy: Boolean, val onFork: (PromptMark) -> Unit)

/**
 * Reverting the session, in place, to before one of its prompts (the agent's
 * `supportsRevert`): the conversation and the files go back, the prompt
 * returns to the composer. [busy] holds every revert back — the turn runs,
 * or a revert is already on its way. Without [revertsShell] the agent
 * restores only its own file edits, which the confirmation says.
 */
class PromptRevert(val busy: Boolean, val revertsShell: Boolean, val onRevert: (PromptMark) -> Unit)

/** The confirmation a revert asks for. */
internal fun revertConfirmBody(revertsShell: Boolean): String =
    "The conversation goes back to before this prompt, and the files the agent changed since are restored. " +
        "The prompt comes back to the composer." +
        if (revertsShell) "" else "\n\nChanges made by shell commands are not undone."

/**
 * The user's prompts in the transcript list, in order, each with the item a
 * jump to it lands on: those among its [rows] — the first of its blocks when
 * a long message is cut into several — then the sends still on their way
 * ([outbox], id and text, as the list shows them). [itemsBefore] counts the
 * items the list shows ahead of the rows (the sync-gap placeholder),
 * [itemsBetween] those between the rows and the sends (the working line).
 */
internal fun promptsOf(
    rows: List<ListRow>,
    itemsBefore: Int,
    outbox: List<Pair<String, String>> = emptyList(),
    itemsBetween: Int = 0,
): List<PromptMark> = buildList {
    rows.forEachIndexed { i, row ->
        val entry = row.entry as? DisplayEntry.UserMessage ?: return@forEachIndexed
        if (row is ListRow.Block && row.index != 0) return@forEachIndexed
        add(PromptMark("e${entry.seq}", oneLine(entry.text), itemsBefore + i, seq = entry.seq, full = entry.text))
    }
    val sendsFrom = itemsBefore + rows.size + itemsBetween
    outbox.forEachIndexed { i, (id, text) -> add(PromptMark("o$id", oneLine(text), sendsFrom + i)) }
}

private fun oneLine(text: String) = text.trim().replace(WHITESPACE, " ")

private val WHITESPACE = Regex("\\s+")

/** Which of [prompts] the reader is in, with [firstVisible] the list's top
 *  item: the last one that starts at or above it; null above the first. */
fun currentPrompt(prompts: List<PromptMark>, firstVisible: Int): Int? =
    prompts.indexOfLast { it.item <= firstVisible }.takeIf { it >= 0 }

/** Every prompt of the session, to jump to one, fork from it or revert to
 *  before it. Opens on [current]. */
@Composable
fun PromptsSheet(
    prompts: List<PromptMark>,
    current: Int?,
    onJump: (PromptMark) -> Unit,
    onDismiss: () -> Unit,
    fork: PromptFork? = null,
    revert: PromptRevert? = null,
) {
    DeckSheet(onDismiss, skipPartiallyExpanded = false) {
        PromptsSheetContent(prompts, current, onJump, onDismiss, fork = fork, revert = revert)
    }
}

/** Whether the prompt at [index] of [prompts] can be forked from: one in the
 *  transcript, and either the agent copies conversations or it is the first. */
internal fun forkable(prompts: List<PromptMark>, index: Int, fork: PromptFork): Boolean {
    val prompt = prompts[index]
    if (prompt.seq == null || fork.busy) return false
    return fork.anyPrompt || prompts.indexOfFirst { it.seq != null } == index
}

/**
 * The prompts oldest first, as the transcript reads, numbered; the one the
 * reader is in stands out and is the one the list opens on, with the prompt
 * before it still in view. With [fork], a prompt that can be forked from
 * carries the fork action at its end.
 */
@Composable
fun PromptsSheetContent(
    prompts: List<PromptMark>,
    current: Int?,
    onJump: (PromptMark) -> Unit,
    onClose: () -> Unit,
    list: LazyListState = rememberLazyListState(initialFirstVisibleItemIndex = maxOf(0, (current ?: 0) - 1)),
    fork: PromptFork? = null,
    revert: PromptRevert? = null,
) {
    SheetHeader(title = "Prompts", subtitle = null, leading = Icons.Outlined.Close to onClose)
    val held = when {
        fork?.busy == true && revert != null -> "A prompt can be forked or reverted to once the turn ends."
        fork?.busy == true -> "A prompt can be forked once the turn ends."
        else -> null
    }
    if (held != null) {
        Row(Modifier.padding(horizontal = Tokens.Space3, vertical = Tokens.Space2)) {
            Note(held)
        }
    }
    var confirming by remember { mutableStateOf<PromptMark?>(null) }
    confirming?.let { prompt ->
        ConfirmDialog(
            title = "Revert to before this prompt?",
            body = revertConfirmBody(revert?.revertsShell == true),
            confirm = "Revert",
            onConfirm = {
                confirming = null
                revert?.onRevert(prompt)
            },
            onDismiss = { confirming = null },
        )
    }
    LazyColumn(
        state = list,
        modifier = Modifier.fillMaxWidth().navigationBarsPadding(),
        contentPadding = PaddingValues(bottom = Tokens.Space5),
    ) {
        itemsIndexed(prompts, key = { _, p -> p.key }) { i, prompt ->
            val here = i == current
            Row(
                Modifier
                    .fillMaxWidth()
                    .background(if (here) Tokens.SurfaceHover else Tokens.SurfaceRaised)
                    .clickable { onJump(prompt) }
                    .padding(horizontal = Tokens.Space5, vertical = Tokens.Space3),
                horizontalArrangement = Arrangement.spacedBy(Tokens.Space3),
                verticalAlignment = Alignment.Top,
            ) {
                Text(
                    "${i + 1}",
                    color = if (here) Tokens.Text else Tokens.TextDim,
                    fontSize = Tokens.TextSm,
                    fontFamily = Tokens.FontMono,
                    textAlign = TextAlign.End,
                    modifier = Modifier.width(28.dp),
                )
                Text(
                    prompt.text.ifEmpty { "No text" },
                    color = if (here) Tokens.Text else Tokens.TextMuted,
                    fontSize = Tokens.TextMd,
                    fontWeight = if (here) FontWeight.Medium else FontWeight.Normal,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                if (revert != null && prompt.seq != null && !revert.busy) {
                    IconAction(Icons.AutoMirrored.Outlined.Undo, "Revert to before this", onClick = { confirming = prompt }, tint = Tokens.TextMuted)
                }
                if (fork != null && forkable(prompts, i, fork)) {
                    IconAction(Icons.AutoMirrored.Outlined.CallSplit, "Fork from here", onClick = { fork.onFork(prompt) }, tint = Tokens.TextMuted)
                }
            }
        }
    }
}
