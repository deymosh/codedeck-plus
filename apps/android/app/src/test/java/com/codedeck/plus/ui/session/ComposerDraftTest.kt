package com.codedeck.plus.ui.session

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.ui.text.TextRange
import org.junit.Assert.assertEquals
import org.junit.Test

/** A draft the screen replaces (a quick prompt, a picked command, a sent
 *  message) and what that does to where the user is typing. */
class ComposerDraftTest {
    @Test
    fun aReplacedDraftPutsTheCursorAtItsEnd() {
        val draft = TextFieldState("fix the", initialSelection = TextRange(0))
        draft.setDraft(appendToDraft(draft.text.toString(), "tests"))
        assertEquals("fix the tests", draft.text.toString())
        assertEquals(TextRange("fix the tests".length), draft.selection)
    }

    @Test
    fun theSameTextLeavesTheCursorWhereTheUserPutIt() {
        val draft = TextFieldState("/review ", initialSelection = TextRange(1))
        draft.setDraft("/review ")
        assertEquals(TextRange(1), draft.selection)
    }
}
