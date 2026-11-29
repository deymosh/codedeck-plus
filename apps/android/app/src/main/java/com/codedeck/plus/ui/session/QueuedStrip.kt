package com.codedeck.plus.ui.session

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ArrowUpward
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.theme.Tokens
import uniffi.client_ffi.UniffiQueuedInput

/** How many held messages the strip lists before it counts the rest. */
internal const val QUEUED_SHOWN = 3

/**
 * What the bridge holds for the session's next turns, right above the
 * controls: each message's start, with Send now (into the running turn, or
 * as a new one) and Remove. [running] says whether a turn will release them
 * ("Queued": the next goes when it ends) or nothing will ("Held": a stop or
 * a restart left them for the user, and they go after the user's next
 * message has run). Nothing shows when nothing is held.
 */
@Composable
internal fun QueuedStrip(
    queued: List<UniffiQueuedInput>,
    running: Boolean,
    onSendNow: (String) -> Unit,
    onRemove: (String) -> Unit,
) {
    if (queued.isEmpty()) return
    Column(Modifier.fillMaxWidth().background(Tokens.SurfaceRaised).padding(start = Tokens.Space3, top = Tokens.Space1)) {
        Text(
            when {
                running -> "Queued · next after this turn"
                else -> "Held · goes after your next message"
            },
            color = Tokens.TextMuted,
            fontSize = Tokens.TextXs,
            fontWeight = FontWeight.Bold,
        )
        queued.take(QUEUED_SHOWN).forEach { item ->
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(Tokens.Space1)) {
                Text(
                    item.preview.replace('\n', ' '),
                    color = Tokens.Text,
                    fontSize = Tokens.TextSm,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f),
                )
                IconButton(onClick = { onSendNow(item.id) }, modifier = Modifier.size(40.dp)) {
                    Icon(Icons.Outlined.ArrowUpward, contentDescription = "Send now", tint = Tokens.TextMuted, modifier = Modifier.size(18.dp))
                }
                IconButton(onClick = { onRemove(item.id) }, modifier = Modifier.size(40.dp)) {
                    Icon(Icons.Outlined.Close, contentDescription = "Remove from the queue", tint = Tokens.TextMuted, modifier = Modifier.size(18.dp))
                }
            }
        }
        if (queued.size > QUEUED_SHOWN) {
            Text(
                "+${queued.size - QUEUED_SHOWN} more",
                color = Tokens.TextDim,
                fontSize = Tokens.TextXs,
                modifier = Modifier.padding(bottom = Tokens.Space1),
            )
        }
    }
}
