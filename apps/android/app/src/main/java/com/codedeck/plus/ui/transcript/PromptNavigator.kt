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
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.components.DeckSheet
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.rows.SheetHeader

/** A prompt the user sent: its key in the transcript list (`e<seq>` for an
 *  entry, `o<id>` for a send not yet in the transcript), its text on one
 *  line, and the list item it starts at. */
data class PromptMark(val key: String, val text: String, val item: Int)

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
        add(PromptMark("e${entry.seq}", oneLine(entry.text), itemsBefore + i))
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

/** Every prompt of the session, to jump to one. Opens on [current]. */
@Composable
fun PromptsSheet(prompts: List<PromptMark>, current: Int?, onJump: (PromptMark) -> Unit, onDismiss: () -> Unit) {
    DeckSheet(onDismiss, skipPartiallyExpanded = false) {
        PromptsSheetContent(prompts, current, onJump, onDismiss)
    }
}

/**
 * The prompts oldest first, as the transcript reads, numbered; the one the
 * reader is in stands out and is the one the list opens on, with the prompt
 * before it still in view.
 */
@Composable
fun PromptsSheetContent(
    prompts: List<PromptMark>,
    current: Int?,
    onJump: (PromptMark) -> Unit,
    onClose: () -> Unit,
    list: LazyListState = rememberLazyListState(initialFirstVisibleItemIndex = maxOf(0, (current ?: 0) - 1)),
) {
    SheetHeader(title = "Prompts", subtitle = null, leading = Icons.Outlined.Close to onClose)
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
            }
        }
    }
}
