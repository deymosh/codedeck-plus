package com.codedeck.plus.ui.components

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.AbstractApplier
import androidx.compose.runtime.BroadcastFrameClock
import androidx.compose.runtime.Composition
import androidx.compose.runtime.Recomposer
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.text.TextRange
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * A form keeps its fields' text as strings while the fields are state-based
 * ones: what the user types reaches the form, what the form puts in reaches
 * the field, and neither echoes back to the other.
 *
 * The field's state is driven the way the keyboard drives it (an edit of
 * the [TextFieldState]), on a composition with no UI, so the test decides
 * when a frame recomposes and when an edit is reported.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class TextFieldSyncTest {
    private var value by mutableStateOf("")
    private var unrelated by mutableStateOf(0)
    private val reports = mutableListOf<String>()
    private lateinit var state: TextFieldState
    private val clock = BroadcastFrameClock()

    /** A form that keeps what it is told, recomposed by [value] and by [unrelated]. */
    private fun form(test: suspend TestScope.() -> Unit) = runTest {
        val recomposer = Recomposer(coroutineContext + clock)
        launch(clock) { recomposer.runRecomposeAndApplyChanges() }
        val composition = Composition(NoNodes, recomposer)
        composition.setContent {
            unrelated.let { }
            state = rememberSyncedTextFieldState(value) {
                reports += it
                value = it
            }
        }
        settle()
        test()
        composition.dispose()
        recomposer.cancel()
    }

    /** Runs what the last writes set off: recompositions, effects, reports. */
    private fun TestScope.settle() = repeat(3) {
        Snapshot.sendApplyNotifications()
        runCurrent()
        clock.sendFrame(0L)
        runCurrent()
    }

    /** What a key does: the text goes in at the cursor, which moves past it. */
    private fun type(text: String) = state.edit {
        val at = selection.start
        replace(at, selection.end, text)
        selection = TextRange(at + text.length)
    }

    @Test
    fun typingReachesTheFormOncePerEdit() = form {
        type("a")
        settle()
        type("b")
        settle()
        assertEquals("ab", value)
        assertEquals(listOf("a", "ab"), reports)
    }

    @Test
    fun aValueTheFormSetsReplacesTheTextWithTheCursorAtTheEnd() = form {
        type("first")
        settle()
        state.edit { selection = TextRange(0) }
        value = "scanned code"
        settle()
        assertEquals("scanned code", state.text.toString())
        assertEquals(TextRange("scanned code".length), state.selection)
        // What is typed next follows the new text, and the replacement
        // itself is not reported back as an edit.
        type("!")
        settle()
        assertEquals("scanned code!", value)
        assertEquals(listOf("first", "scanned code!"), reports)
    }

    @Test
    fun typingKeepsTheCursorWhereTheUserPutIt() = form {
        type("hello")
        settle()
        state.edit { selection = TextRange(0) }
        type("> ")
        settle()
        assertEquals("> hello", value)
        assertEquals(TextRange(2), state.selection)
    }

    @Test
    fun aRecompositionBeforeAKeystrokeIsReportedKeepsTheKeystroke() = form {
        type("a")
        settle()
        // A frame is due for something else on the form; the keystroke
        // lands before that frame runs, and is reported after it.
        // (The clock runs a frame's recomposition inside `sendFrame`.)
        unrelated++
        Snapshot.sendApplyNotifications()
        runCurrent()
        type("b")
        clock.sendFrame(0L)
        settle()
        assertEquals("ab", state.text.toString())
        assertEquals("ab", value)
    }

    @Test
    fun aRowReusedForAnotherItemShowsThatItem() = form {
        value = "model-a"
        settle()
        type("-typed")
        settle()
        value = "model-b"
        settle()
        assertEquals("model-b", state.text.toString())
        assertEquals(listOf("model-a-typed"), reports)
    }
}

/** The composition emits no nodes: only the state and its effects run. */
private object NoNodes : AbstractApplier<Unit>(Unit) {
    override fun insertTopDown(index: Int, instance: Unit) = Unit
    override fun insertBottomUp(index: Int, instance: Unit) = Unit
    override fun remove(index: Int, count: Int) = Unit
    override fun move(from: Int, to: Int, count: Int) = Unit
    override fun onClear() = Unit
}
