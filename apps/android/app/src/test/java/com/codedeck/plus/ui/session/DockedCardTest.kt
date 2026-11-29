package com.codedeck.plus.ui.session

import com.codedeck.plus.ui.transcript.DisplayEntry
import com.codedeck.plus.ui.transcript.OptionChoice
import com.codedeck.plus.ui.transcript.PendingPermissionSummary
import com.codedeck.plus.ui.transcript.PermissionOption
import com.codedeck.plus.ui.transcript.QuestionView
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** Which card the approval dock holds, from the transcript, the core's
 *  pending permission and the session's state. */
class DockedCardTest {

    private val options = listOf(PermissionOption("allow", "Allow", "allow_once"), PermissionOption("deny", "Deny", "reject_once"))

    private fun permission(seq: Long, id: String) =
        DisplayEntry.PermissionRequest(seq, id, toolName = "Bash", toolKind = "execute", title = "ls", options = options)

    private fun pending(id: String) = PendingPermissionSummary(requestId = id, toolName = "Bash", title = "ls", options = options)

    private fun plan(seq: Long, id: String, answered: String? = null) =
        DisplayEntry.PlanApproval(seq, id, options = listOf(OptionChoice("go", "Go")), answered = answered)

    private fun ask(seq: Long, id: String, count: Int) =
        DisplayEntry.Question(seq, id, (0 until count).map { QuestionView(it, question = "Q$it?") })

    @Test
    fun nothing_waits_nothing_docks() {
        assertNull(dockedCardOf(listOf(permission(1, "r1")), emptySet(), null, "idle"))
    }

    @Test
    fun the_pending_permission_docks_whatever_the_state_says() {
        // The core's pending permission is the bar that kept a session from
        // deadlocking on a card out of sight: no state may hide it.
        val card = dockedCardOf(listOf(permission(1, "r1")), emptySet(), pending("r1"), "running")
        assertEquals("r1", (card as DockCard.Permission).requestId)
        // Not among the rows (inside a sub-agent's steps): still docked.
        assertEquals("r9", dockedCardOf(emptyList(), emptySet(), pending("r9"), "waiting_permission")?.requestId)
    }

    @Test
    fun a_question_docks_only_while_the_session_waits_on_one_at_its_next_question() {
        val entries = listOf(ask(1, "q1", 3))
        assertNull(dockedCardOf(entries, emptySet(), null, "idle"))
        val card = dockedCardOf(entries, setOf("q1:q0"), null, "waiting_question") as DockCard.Question
        assertEquals(1, card.question.index)
        assertNull(dockedCardOf(entries, setOf("q1:q0", "q1:q1", "q1:q2"), null, "waiting_question"))
        // The next question is a new card to the dock: its first moment re-arms.
        val first = dockedCardOf(entries, emptySet(), null, "waiting_question")!!
        assert(first.dockKey != card.dockKey)
    }

    @Test
    fun a_plan_docks_while_the_session_waits_on_an_approval_until_it_is_answered() {
        assertNull(dockedCardOf(listOf(plan(1, "p1")), emptySet(), null, "idle"))
        assertEquals("p1", (dockedCardOf(listOf(plan(1, "p1")), emptySet(), null, "waiting_permission") as DockCard.Plan).requestId)
        assertNull(dockedCardOf(listOf(plan(1, "p1")), setOf("p1"), null, "waiting_permission"))
        assertNull(dockedCardOf(listOf(plan(1, "p1", answered = "Approved")), emptySet(), null, "waiting_permission"))
    }

    @Test
    fun a_tap_in_the_first_moment_after_a_card_docks_does_nothing() {
        // Allow takes Send's place: a thumb already on its way must not grant.
        assertEquals(false, dockArmed(dockedAt = 1_000, now = 1_000 + DOCK_ARM_MS - 1))
        assertEquals(true, dockArmed(dockedAt = 1_000, now = 1_000 + DOCK_ARM_MS))
    }

    @Test
    fun of_two_open_cards_the_later_docks() {
        val planFirst = listOf(plan(1, "p1"), permission(2, "r1"))
        assertEquals("r1", dockedCardOf(planFirst, emptySet(), pending("r1"), "waiting_permission")?.requestId)
        val permissionFirst = listOf(permission(1, "r1"), plan(2, "p1"))
        assertEquals("p1", dockedCardOf(permissionFirst, emptySet(), pending("r1"), "waiting_permission")?.requestId)
    }
}
