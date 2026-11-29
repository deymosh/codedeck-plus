package com.codedeck.plus.ui.transcript

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** The prompt navigator's jumps land on the list item that shows the prompt. */
class PromptNavigatorTest {

    private fun user(seq: Long, text: String) = DisplayEntry.UserMessage(seq, text)
    private fun agent(seq: Long, text: String) = DisplayEntry.AgentMessage(seq, text)

    @Test
    fun a_prompt_cut_into_blocks_is_one_prompt_at_its_first_block() {
        val long = (1..400).joinToString("\n\n") { "Paragraph $it of a long prompt." }
        val entries = listOf(user(1, "Fix the relay"), agent(2, "Done."), user(3, long), agent(4, "Read it."), user(5, "Thanks"))
        val rows = listRowsOf(entries)
        val blocks = rows.count { it.entry.seq == 3L }
        check(blocks > 1) { "the fixture's long prompt must be cut into blocks" }

        val prompts = promptsOf(rows, itemsBefore = 0)

        assertEquals(listOf("e1", "e3", "e5"), prompts.map { it.key })
        assertEquals(listOf(0, 2, 2 + blocks + 1), prompts.map { it.item })
        prompts.forEach { assertEquals(it.key, "e${rows[it.item].entry.seq}") }
    }

    @Test
    fun sends_not_yet_in_the_transcript_follow_the_rows_and_the_working_line() {
        val rows = listRowsOf(listOf(user(1, "a"), agent(2, "b")))
        val prompts = promptsOf(rows, itemsBefore = 1, outbox = listOf("x" to "Also run it", "y" to "And push"), itemsBetween = 1)
        assertEquals(listOf("e1", "ox", "oy"), prompts.map { it.key })
        // The gap, the two rows, the working line, then the sends.
        assertEquals(listOf(1, 4, 5), prompts.map { it.item })
    }

    @Test
    fun the_sync_gap_placeholder_moves_every_jump_down_one_item() {
        val rows = listRowsOf(listOf(user(1, "a"), agent(2, "b"), user(3, "c")))
        assertEquals(listOf(1, 3), promptsOf(rows, itemsBefore = 1).map { it.item })
    }

    @Test
    fun a_prompt_reads_on_one_line() {
        val rows = listRowsOf(listOf(user(1, "  Fix the relay\n\n  and its tests\t now ")))
        assertEquals("Fix the relay and its tests now", promptsOf(rows, 0).single().text)
    }

    @Test
    fun the_reader_is_in_the_last_prompt_that_starts_at_or_above_the_top() {
        val prompts = listOf(PromptMark("e1", "a", 2), PromptMark("e3", "b", 5), PromptMark("e5", "c", 9))
        assertNull(currentPrompt(prompts, firstVisible = 1))
        assertEquals(0, currentPrompt(prompts, firstVisible = 2))
        assertEquals(0, currentPrompt(prompts, firstVisible = 4))
        assertEquals(1, currentPrompt(prompts, firstVisible = 5))
        assertEquals(2, currentPrompt(prompts, firstVisible = 40))
    }
}
