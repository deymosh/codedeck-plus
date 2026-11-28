package com.codedeck.plus.ui.components

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow

/**
 * A [TextFieldState] for a field whose text the caller keeps as a `String`
 * (`value` in, [onValueChange] out), so a form's state stays where it is
 * while the field is a state-based one.
 *
 * The field owns its text and cursor while the user types; each edit is
 * reported once. A `value` other than the last text both sides agreed on
 * (a scanned code, a cleared field, a row reused for another item) replaces
 * the text with the cursor at its end. The caller keeps what it is told: an
 * edit it refused would stay in the field until it next recomposes. The
 * comparison is with that agreed text, not with the field's: a keystroke
 * is in the field before it is reported, so a recomposition that runs in
 * between still carries the previous `value`, and is not a replacement.
 */
@Composable
internal fun rememberSyncedTextFieldState(value: String, onValueChange: (String) -> Unit): TextFieldState {
    val state = remember { TextFieldState(value) }
    val agreed = remember { AgreedText(value) }
    val report by rememberUpdatedState(onValueChange)
    SideEffect {
        if (value != agreed.text) {
            agreed.text = value
            if (state.text.toString() != value) state.setTextAndPlaceCursorAtEnd(value)
        }
    }
    LaunchedEffect(state) {
        snapshotFlow { state.text.toString() }.collect { text ->
            if (text != agreed.text) {
                agreed.text = text
                report(text)
            }
        }
    }
    return state
}

/** Not snapshot state: it is bookkeeping between the two sides, read and
 *  written only on the main thread, and must not itself recompose anything. */
private class AgreedText(var text: String)
