package com.codedeck.plus.ui.session

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import com.codedeck.plus.ui.components.IconAction
import com.codedeck.plus.ui.components.RowSpinner
import com.codedeck.plus.ui.theme.Tokens
import uniffi.client_ffi.UniffiSessionRevert

/**
 * Where the session's revert stands, above the composer: "Reverting…" while
 * the machine works on it, then — only when it did not revert — why, until
 * [onDismiss]. One that worked says nothing here: its fold in the
 * transcript and the prompt back in the composer say it.
 */
@Composable
fun RevertStatus(revert: UniffiSessionRevert?, onDismiss: () -> Unit) {
    when {
        revert == null -> {}
        revert.busy -> Row(
            Modifier.fillMaxWidth().padding(horizontal = Tokens.Space3, vertical = Tokens.Space2),
            horizontalArrangement = Arrangement.spacedBy(Tokens.Space2),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            RowSpinner()
            Text("Reverting…", color = Tokens.TextMuted, fontSize = Tokens.TextSm)
        }
        revert.error != null -> Row(
            Modifier
                .fillMaxWidth()
                .clip(RoundedCornerShape(Tokens.RadiusSm))
                .background(Tokens.Danger.copy(alpha = 0.12f))
                .padding(start = Tokens.Space2),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            // An agent's own reason may already say it could not.
            val why = revert.error.orEmpty().let { if (it.startsWith("Could not")) it else "Could not revert: $it" }
            Text(why, color = Tokens.Danger, fontSize = Tokens.TextSm, modifier = Modifier.weight(1f))
            IconAction(Icons.Outlined.Close, "Dismiss", onClick = onDismiss, tint = Tokens.Danger)
        }
    }
}
