package com.codedeck.plus.ui.transcript

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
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
    fun a_prompt_in_the_transcript_carries_its_seq_and_whole_text_for_a_fork() {
        val rows = listRowsOf(listOf(user(7, "  Fix the relay\n\nand its tests ")))
        val prompt = promptsOf(rows, 0, outbox = listOf("x" to "Push")).first()
        assertEquals(7L, prompt.seq)
        assertEquals("  Fix the relay\n\nand its tests ", prompt.full)
    }

    @Test
    fun only_the_first_prompt_forks_on_an_agent_that_cannot_copy_and_none_while_busy() {
        val prompts = listOf(PromptMark("e1", "a", 0, seq = 1), PromptMark("e3", "b", 2, seq = 3), PromptMark("ox", "c", 4))
        val first = PromptFork(anyPrompt = false, busy = false) {}
        assertEquals(listOf(true, false, false), prompts.indices.map { forkable(prompts, it, first) })
        val any = PromptFork(anyPrompt = true, busy = false) {}
        // A send not yet in the transcript has no seq to fork at.
        assertEquals(listOf(true, true, false), prompts.indices.map { forkable(prompts, it, any) })
        val busy = PromptFork(anyPrompt = true, busy = true) {}
        assertEquals(listOf(false, false, false), prompts.indices.map { forkable(prompts, it, busy) })
    }

    @Test
    fun a_prompt_a_revert_took_back_is_no_longer_listed() {
        val rows = listRowsOf(
            listOf(
                user(1, "Fix the relay"),
                DisplayEntry.Reverted(seq = 3, revertSeq = 5, prompts = 1, rows = listOf(user(3, "Rewrite it"))),
                user(6, "Add a test first"),
            ),
        )
        assertEquals(listOf(1L, 6L), promptsOf(rows, 0).map { it.seq })
    }

    @Test
    fun a_fold_opens_apart_from_its_first_prompt_and_from_a_fold_nested_in_it() {
        val inner = DisplayEntry.Reverted(seq = 1, revertSeq = 3, prompts = 1, rows = listOf(user(1, "a")))
        val outer = DisplayEntry.Reverted(seq = 1, revertSeq = 6, prompts = 2, rows = listOf(inner, user(4, "b")))
        assertEquals(3, setOf(expandKey(outer), expandKey(inner), expandKey(user(1, "a"))).size)
    }

    @Test
    fun a_revert_warns_where_commands_changes_stay() {
        assertTrue(revertConfirmBody(revertsShell = false).endsWith("Changes made by shell commands are not undone."))
        assertFalse(revertConfirmBody(revertsShell = true).contains("shell"))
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
