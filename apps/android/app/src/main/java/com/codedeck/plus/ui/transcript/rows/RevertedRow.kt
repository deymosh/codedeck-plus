package com.codedeck.plus.ui.transcript.rows

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Undo
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.DisplayEntry

/** "Reverted 2 prompts · 3 files restored": what a revert's fold says. */
internal fun revertedSummary(item: DisplayEntry.Reverted): String {
    val prompts = "Reverted ${item.prompts} prompt${if (item.prompts != 1) "s" else ""}"
    val files = item.files.size
    return if (files == 0) prompts else "$prompts · $files file${if (files != 1) "s" else ""} restored"
}

/**
 * What a revert took back, as one quiet line between dividers — the
 * conversation goes on below it. Tapping it unfolds the rows it holds,
 * dimmed, as history rather than the conversation: [content] draws them.
 */
@Composable
fun RevertedRow(item: DisplayEntry.Reverted, expanded: Boolean, onToggle: () -> Unit, content: @Composable () -> Unit) {
    Column(Modifier.fillMaxWidth()) {
        Row(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(Tokens.RadiusMd))
                .clickable(onClick = onToggle)
                .padding(vertical = Tokens.Space2),
            horizontalArrangement = Arrangement.spacedBy(Tokens.Space2),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            HorizontalDivider(Modifier.weight(1f), color = Tokens.Border)
            Icon(Icons.AutoMirrored.Outlined.Undo, contentDescription = null, tint = Tokens.TextDim, modifier = Modifier.size(14.dp))
            Text(revertedSummary(item), color = Tokens.TextDim, fontSize = Tokens.TextXs)
            Icon(
                if (expanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                contentDescription = if (expanded) "Hide what was reverted" else "Show what was reverted",
                tint = Tokens.TextDim,
                modifier = Modifier.size(16.dp),
            )
            HorizontalDivider(Modifier.weight(1f), color = Tokens.Border)
        }
        if (expanded) {
            Column(
                Modifier.fillMaxWidth().alpha(0.5f).padding(top = Tokens.Space1),
                verticalArrangement = Arrangement.spacedBy(Tokens.Space2),
            ) {
                content()
                if (item.files.isNotEmpty()) {
                    Text(
                        "Restored: " + item.files.joinToString(", "),
                        color = Tokens.TextMuted,
                        fontSize = Tokens.TextXs,
                        fontFamily = Tokens.FontMono,
                    )
                }
            }
            // Where the history ends and the conversation picks up again.
            HorizontalDivider(Modifier.padding(top = Tokens.Space2), color = Tokens.Border)
        }
    }
}
