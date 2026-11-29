package com.codedeck.plus.ui.transcript

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.client_ffi.UniffiOutboxItem

/** Which of a session's sends the transcript still shows as pending rows. */
class OutboxCoverageTest {

    private fun item(id: String, text: String, state: String, queued: Boolean = false, at: Long = 1) =
        UniffiOutboxItem(id, "m", "s", text, state, at.toULong(), null, 1u, queued)

    @Test
    fun a_queued_send_leaves_the_transcript_once_the_bridge_holds_it() {
        val items = listOf(
            item("held", "then run lint", "confirmed", queued = true, at = 1),
            item("sending", "and the tests", "published", queued = true, at = 2),
            item("plain", "hello", "confirmed", at = 3),
        )
        // The held one is the bridge's list's to show; one not yet acknowledged
        // (or failed, with its Retry) and a plain send stay until covered.
        assertEquals(listOf("sending", "plain"), visibleOutboxItems(items, "m", "s", emptyList()).map { it.id })
    }

    @Test
    fun a_released_queued_send_is_covered_by_its_entry_like_any_other() {
        val items = listOf(item("q", "then run lint", "confirmed", queued = true), item("p", "then run lint", "confirmed", at = 2))
        val entries = listOf(DisplayEntry.UserMessage(1, "then run lint"))
        assertEquals(listOf("p"), visibleOutboxItems(items, "m", "s", entries).map { it.id })
    }
}
