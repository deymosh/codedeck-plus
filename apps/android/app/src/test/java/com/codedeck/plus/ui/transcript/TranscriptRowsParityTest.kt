package com.codedeck.plus.ui.transcript

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import app.cash.paparazzi.DeviceConfig
import app.cash.paparazzi.Paparazzi
import com.android.ide.common.rendering.api.SessionParams
import com.codedeck.plus.ui.theme.CodeDeckTheme
import com.codedeck.plus.ui.theme.Tokens
import com.codedeck.plus.ui.transcript.rows.ActivityBar
import com.codedeck.plus.ui.transcript.rows.ActivityRow
import com.codedeck.plus.ui.transcript.rows.ActivitySheetContent
import com.codedeck.plus.ui.transcript.rows.TaskRow
import com.codedeck.plus.ui.transcript.rows.DiffRow
import com.codedeck.plus.ui.session.RevertStatus
import uniffi.client_ffi.UniffiSessionRevert
import com.codedeck.plus.ui.transcript.rows.AgentTextRow
import com.codedeck.plus.ui.transcript.rows.RevertedRow
import com.codedeck.plus.ui.transcript.rows.UserMessageRow
import com.codedeck.plus.ui.transcript.rows.ToolSheetContent
import com.codedeck.plus.ui.transcript.rows.PermissionCard
import com.codedeck.plus.ui.transcript.rows.PlanApprovalCard
import com.codedeck.plus.ui.transcript.rows.QuestionCard
import com.codedeck.plus.ui.transcript.rows.ToolGroupRow
import org.junit.Rule
import org.junit.Test
import androidx.compose.runtime.CompositionLocalProvider
import com.codedeck.plus.ui.components.AgentLook
import com.codedeck.plus.ui.components.LocalAgentLook
import com.codedeck.plus.ui.DesignFixtures

/**
 * Paparazzi goldens for a representative sample of transcript rows and
 * cards, sourced from the same shared fixture
 * `crates/client-ffi/fixtures/display_entries_corpus.json` that
 * `DisplayEntriesFixtureTest.kt` decodes — one corpus, exercised as both a
 * decode-correctness test and a render-fidelity golden.
 *
 * Each card kind is covered once in its PENDING (unanswered) state; the
 * resolved-state branches are the simple `answered`/`responded` early return
 * in each card rather than a rendering risk.
 */
class TranscriptRowsParityTest {

    @get:Rule
    val paparazzi = Paparazzi(
        deviceConfig = DeviceConfig.PIXEL_6.copy(softButtons = false),
        renderingMode = SessionParams.RenderingMode.V_SCROLL,
        showSystemUi = false,
    )

    @Composable
    private fun Dark(content: @Composable () -> Unit) {
        CodeDeckTheme {
            Surface(color = Tokens.Bg, contentColor = Tokens.Text) {
                Column(Modifier.background(Tokens.Bg).fillMaxWidth().padding(16.dp)) { content() }
            }
        }
    }

    /** Lone calls and the working line as each agent's look draws them: the
     *  result line after its mark, and Claude Code's counter. */
    @Test
    fun styled_tool_rows() {
        fun call(kind: String, verb: String, title: String, result: String, error: Boolean = false) = DisplayEntry.ToolGroup(
            seq = 0,
            steps = listOf(ToolStep.Call(0, "c-$kind", kind, kind, title, verb = verb, activeVerb = verb, result = ToolResultView(result, error))),
            summary = verb, subject = title, failed = if (error) 1 else 0,
        )
        val rows = listOf(
            call("execute", "Ran", "cargo test -p core", "running 9 tests\ntest a ... ok\ntest result: ok. 9 passed"),
            call("read", "Read", "pool.ts", (1..212).joinToString("\n") { "line $it" }),
            call("search", "Searched", "SimplePool", "pool.ts:12\nrelay.ts:40\nindex.ts:3"),
            call("execute", "Ran", "npm run lint", "error: 'x' is never used", error = true),
        )
        val looks = listOf(
            AgentLook.of("Claude Code", DesignFixtures.claudeStyle, "plan"),
            AgentLook.of("OpenCode", DesignFixtures.opencodeStyle, "build"),
        )
        paparazzi.snapshot {
            Dark {
                Column {
                    looks.forEach { look ->
                        CompositionLocalProvider(LocalAgentLook provides look) {
                            rows.forEach { ToolGroupRow(it, live = false, onOpen = {}) }
                            ActivityRow(null, turn = 3, onOpen = null, turnStartedAt = 1_000_000L, tokens = 1_234, clock = { 1_012_400L })
                        }
                    }
                }
            }
        }
    }

    @Test
    fun tool_group_rows() {
        val groups = DesignFixtures.transcript().filterIsInstance<DisplayEntry.ToolGroup>()
        val work = editGroup()
        // A lone running command, as the transcript shows it mid-turn.
        val lone = work.copy(
            steps = listOf((work.steps[1] as ToolStep.Call).copy(result = null, durationMs = null)),
            summary = "Ran",
            subject = "cargo test -p core \\…",
            added = 0, removed = 0, failed = 0, durationMs = null,
        )
        paparazzi.snapshot {
            Dark {
                Column {
                    groups.forEach { ToolGroupRow(it, live = false, onOpen = {}) }
                    ToolGroupRow(lone, live = true, onOpen = {})
                    ActivityRow(lone.runningCall, turn = 0, onOpen = {})
                    ActivityRow(null, turn = 0, onOpen = null)
                    // A sub-agent at work, and background tasks as rows.
                    ActivityRow(agentGroup().steps[0] as ToolStep.Call, turn = 0, onOpen = {})
                    DesignFixtures.transcript().filterIsInstance<DisplayEntry.Task>().forEach { TaskRow(it) }
                    TaskRow(DisplayEntry.Task(0, "bg-2", "shell", "npm run dev", "stopped"))
                }
            }
        }
    }

    @Composable
    private fun Sheet(content: @Composable () -> Unit) {
        CodeDeckTheme {
            Surface(color = Tokens.SurfaceRaised, contentColor = Tokens.Text) {
                Column(Modifier.background(Tokens.SurfaceRaised).fillMaxWidth().padding(top = 16.dp)) { content() }
            }
        }
    }

    @Test
    fun tool_sheet_timeline() {
        val work = DesignFixtures.transcript().filterIsInstance<DisplayEntry.ToolGroup>()[1]
        paparazzi.snapshot { Sheet { ToolSheetContent(work, live = false, openPath = emptyList(), onOpenPath = {}, onClose = {}) } }
    }

    @Test
    fun tool_sheet_edit_page() {
        val work = editGroup()
        paparazzi.snapshot { Sheet { ToolSheetContent(work, live = false, openPath = listOf(work.steps[0].seq), onOpenPath = {}, onClose = {}) } }
    }

    @Test
    fun tool_sheet_failed_command_page() {
        val work = editGroup()
        paparazzi.snapshot { Sheet { ToolSheetContent(work, live = false, openPath = listOf(work.steps[1].seq), onOpenPath = {}, onClose = {}) } }
    }

    /** The group with an edit and a failed command. */
    private fun editGroup(): DisplayEntry.ToolGroup =
        DesignFixtures.transcript().filterIsInstance<DisplayEntry.ToolGroup>().first { it.added > 0 }

    /** The group holding the corpus's sub-agent, checklist and background
     *  command. */
    private fun agentGroup(): DisplayEntry.ToolGroup =
        DesignFixtures.transcript().filterIsInstance<DisplayEntry.ToolGroup>().first { g -> g.steps.any { (it as? ToolStep.Call)?.toolKind == "agent" } }

    @Test
    fun tool_sheet_agent_page() {
        val group = agentGroup()
        paparazzi.snapshot { Sheet { ToolSheetContent(group, live = true, openPath = listOf(group.steps[0].seq), onOpenPath = {}, onClose = {}) } }
    }

    @Test
    fun tool_sheet_agent_timeline() {
        val group = agentGroup()
        paparazzi.snapshot { Sheet { ToolSheetContent(group, live = true, openPath = emptyList(), onOpenPath = {}, onClose = {}) } }
    }

    /** Reasoning is Markdown as often as not: it renders as such. */
    @Test
    fun tool_sheet_thinking_page() {
        val thinking = ToolStep.Thinking(
            7,
            "The flake is **timing**, not logic:\n\n1. `reconnect()` races the close handler\n2. the test waits a fixed `200ms`\n\nSo the fix belongs in the test's wait.",
        )
        val group = DisplayEntry.ToolGroup(seq = 7, steps = listOf(thinking, ToolStep.Thinking(8, "Then run it.")), summary = "Thought")
        paparazzi.snapshot { Sheet { ToolSheetContent(group, live = false, openPath = listOf(7), onOpenPath = {}, onClose = {}) } }
    }

    @Test
    fun tool_sheet_plan_page() {
        val group = agentGroup()
        paparazzi.snapshot { Sheet { ToolSheetContent(group, live = false, openPath = listOf(group.steps[1].seq), onOpenPath = {}, onClose = {}) } }
    }

    @Test
    fun activity_sheet() {
        paparazzi.snapshot {
            Sheet { ActivitySheetContent(DesignFixtures.activity(), live = false, canStop = true, onOpenAgent = {}, onStopTask = {}, onClose = {}) }
        }
    }

    /** The prompts sheet opened from the fourth prompt: the list starts one
     *  above it, a long prompt ends in an ellipsis, and each prompt carries
     *  the revert and fork actions (an agent that does both, its turn over). */
    @Test
    fun prompts_sheet() {
        val prompts = listOf(
            "Why does the relay drop the AUTH challenge after a reconnect?",
            "Add a test for it first, then fix it",
            "Run the whole check",
            "The Windows job failed on the socket test: it binds a fixed port that another test also uses, so pick a free one each time and read it back from the listener instead",
            "Good. Now write the commit message",
            "Push it",
        ).mapIndexed { i, text -> PromptMark(key = "e$i", text = text, item = i * 3, seq = i * 3L + 1) }
        paparazzi.snapshot {
            Sheet {
                Column(Modifier.height(520.dp)) {
                    PromptsSheetContent(
                        prompts,
                        current = 3,
                        onJump = {},
                        onClose = {},
                        fork = PromptFork(anyPrompt = true, busy = false) {},
                        revert = PromptRevert(busy = false, revertsShell = false) {},
                    )
                }
            }
        }
    }

    /** A revert's fold between the conversation's rows: folded, then open
     *  on what it took back, dimmed, and the files it restored. */
    @Test
    fun reverted_row() {
        val folded = DisplayEntry.Reverted(seq = 3, revertSeq = 9, prompts = 2, files = listOf("src/relay.rs", "src/relay_test.rs"))
        paparazzi.snapshot {
            Dark {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    UserMessageRow("Why does the relay drop the AUTH challenge?")
                    RevertedRow(folded, expanded = false, onToggle = {}) {}
                    RevertedRow(folded.copy(prompts = 1, files = emptyList()), expanded = true, onToggle = {}) {
                        UserMessageRow("Rewrite the reconnect loop")
                        AgentTextRow("Rewrote it around a backoff timer.")
                    }
                    UserMessageRow("Add a test for it first, then fix it")
                }
            }
        }
    }

    /** Above the composer: a revert on its way, then one the machine refused. */
    @Test
    fun revert_status() {
        paparazzi.snapshot {
            Dark {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    RevertStatus(UniffiSessionRevert(seq = 7uL, busy = true, error = null)) {}
                    RevertStatus(
                        UniffiSessionRevert(
                            seq = 7uL,
                            busy = false,
                            error = "The session is still working — stop it or wait for the turn to end, then revert.",
                        ),
                    ) {}
                    RevertStatus(UniffiSessionRevert(seq = 7uL, busy = false, error = "Could not revert: the conversation has no message \"Push it\" to go back to.")) {}
                }
            }
        }
    }

    @Test
    fun activity_bar() {
        val a = DesignFixtures.activity()
        paparazzi.snapshot {
            Dark {
                Column {
                    ActivityBar(a, live = false, onOpen = {})
                    // No plan: what the sub-agent does leads.
                    ActivityBar(a.copy(todos = emptyList()), live = false, onOpen = {})
                }
            }
        }
    }

    @Test
    fun diff_card() {
        val diff = DesignFixtures.transcript().filterIsInstance<DisplayEntry.Diff>().first()
        paparazzi.snapshot { Dark { DiffRow(diff.path, diff.lines, diff.truncated, expanded = false, onToggle = {}) } }
    }

    @Test
    fun permission_card_pending() {
        val permission = DesignFixtures.transcript().filterIsInstance<DisplayEntry.PermissionRequest>().last()
        paparazzi.snapshot {
            Dark { PermissionCard(permission, "machine", "session", responded = false, actions = {}) }
        }
    }

    @Test
    fun plan_approval_card_pending() {
        val plan = DesignFixtures.transcript().filterIsInstance<DisplayEntry.PlanApproval>().first()
        paparazzi.snapshot {
            Dark { PlanApprovalCard(plan, "machine", "session", responded = false, choice = null, actions = {}) }
        }
    }

    @Test
    fun question_card_pending() {
        val question = DesignFixtures.transcript().filterIsInstance<DisplayEntry.Question>().first()
        paparazzi.snapshot {
            Dark { QuestionCard(question, "machine", "session", respondedCards = emptySet(), actions = {}) }
        }
    }

    @Test
    fun question_group_card_pending() {
        val group = DesignFixtures.transcript().filterIsInstance<DisplayEntry.Question>().first { it.questions.size > 1 }
        paparazzi.snapshot {
            Dark { QuestionCard(group, "machine", "session", respondedCards = emptySet(), actions = {}) }
        }
    }
}
