package com.codedeck.plus.ui.session

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.codedeck.plus.ui.theme.Tokens

/**
 * The session's single top bar: back, and what this session is and where it
 * works (title over the workspace path). The session's own state is not
 * repeated here: a running turn has the transcript's activity line, waiting
 * sessions have the approval dock, and a failed send
 * has the [SendFailedBar], each with the control that answers it. The relay
 * link state lives on the sessions list.
 */
@Composable
internal fun SessionTopBar(
    title: String,
    workspace: String?,
    sessionState: String?,
    onBack: (() -> Unit)?,
    /** At the right end: the context ring. */
    trailing: (@Composable () -> Unit)? = null,
) {
    Row(
        Modifier
            .fillMaxWidth()
            .background(Tokens.Surface)
            .padding(end = Tokens.Space2, start = if (onBack == null) Tokens.Space3 else 0.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (onBack != null) {
            IconButton(onClick = onBack) {
                Icon(Icons.AutoMirrored.Outlined.ArrowBack, contentDescription = "Sessions", tint = Tokens.Text)
            }
        }
        Column(Modifier.weight(1f).padding(vertical = Tokens.Space2)) {
            Text(
                title,
                color = Tokens.Text,
                fontSize = Tokens.TextMd,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            // The workspace, trimmed from the START: the end of a path (the
            // project folder) is the part that tells sessions apart. A state
            // with no surface of its own (e.g. an ended session) leads it.
            val quietState = sessionState?.takeIf {
                it !in setOf("running", "idle", "waiting_permission", "waiting_question")
            }
            val subtitle = listOfNotNull(quietState, workspace?.takeIf { it.isNotBlank() }).joinToString(" · ")
            if (subtitle.isNotEmpty()) {
                Text(
                    subtitle,
                    color = Tokens.TextMuted,
                    fontSize = Tokens.TextXs,
                    fontFamily = Tokens.FontMono,
                    maxLines = 1,
                    overflow = TextOverflow.StartEllipsis,
                )
            }
        }
        trailing?.invoke()
    }
}

/** The oldest failed send's line, right above the controls: what
 *  failed to go out (plus how many more are waiting behind it) and its
 *  Retry. */
@Composable
internal fun SendFailedBar(text: String, failedCount: Int, onRetry: () -> Unit) {
    Row(
        Modifier
            .fillMaxWidth()
            .background(Tokens.Warn.copy(alpha = 0.12f))
            .padding(start = Tokens.Space2, end = Tokens.Space1),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            if (failedCount > 1) "Send failed ($failedCount)" else "Send failed",
            color = Tokens.Warn,
            fontSize = Tokens.TextSm,
            fontWeight = FontWeight.Bold,
            maxLines = 1,
        )
        Text(
            text.replace('\n', ' '),
            color = Tokens.TextMuted,
            fontSize = Tokens.TextSm,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).padding(start = Tokens.Space2),
        )
        TextButton(onClick = onRetry) {
            Text("Retry", color = Tokens.Text, fontSize = Tokens.TextSm)
        }
    }
}
