package com.codedeck.plus.ui.session

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.client_ffi.UniffiModelEntry

/** The header's name for the session's model: the agent's tag, else the
 *  model list's name, else the id. */
class ModelLabelTest {
    private val claudeTags = mapOf("claude-opus-5" to "O5", "claude-sonnet-4-6" to "S4.6")
    private fun entry(id: String, label: String?) = UniffiModelEntry(id, label, null, null, emptyList())

    @Test
    fun aModelTheAgentTagsReadsByItsTagEvenWhenListed() {
        val listed = listOf(listOf(entry("claude-opus-5", "Opus 5")))
        assertEquals("O5", modelLabel("claude-opus-5", claudeTags, listed))
        assertEquals("S4.6", modelLabel("claude-sonnet-4-6", claudeTags, emptyList()))
    }

    @Test
    fun stripsTheOneMContextMarkerBeforeLookup() {
        // These would read `claude-opus-5[1m]` in a badge with room for a
        // handful of characters; the 1M window is already visible in the
        // context figure beside the tag.
        assertEquals("O5", modelLabel("claude-opus-5[1m]", claudeTags, emptyList()))
        assertEquals("O5", modelLabel("claude-opus-5-1m", claudeTags, emptyList()))
    }

    @Test
    fun aListedModelReadsByItsListName() {
        val opencode = listOf(entry("ccr/OpenCode Go/deepseek-v4.1-flash", "deepseek-v4.1-flash"))
        val profile = listOf(entry("kimi-k3", "Kimi K3"), entry("blank", " "))
        val lists = listOf(opencode, profile)
        assertEquals("deepseek-v4.1-flash", modelLabel("ccr/OpenCode Go/deepseek-v4.1-flash", emptyMap(), lists))
        assertEquals("Kimi K3", modelLabel("kimi-k3", emptyMap(), lists))
        assertEquals("a blank name is no name", "blank", modelLabel("blank", emptyMap(), lists))
    }

    @Test
    fun anyOtherModelReadsByItsId() {
        // A new release, or a model no list names: no guessing at a vendor's
        // naming, the header's marquee keeps a long id legible.
        assertEquals("claude-opus-9", modelLabel("claude-opus-9", claudeTags, emptyList()))
        assertEquals("a context marker is legible beside the tag already", "claude-opus-9", modelLabel("claude-opus-9[1m]", claudeTags, emptyList()))
        assertEquals("Z.ai (Global) - Coding Plan/glm-5.3-flash", modelLabel("Z.ai (Global) - Coding Plan/glm-5.3-flash", emptyMap(), emptyList()))
    }

    @Test
    fun reportsQuestionMarkRatherThanGuessingWhenNoModelIsRecorded() {
        assertEquals("?", modelLabel(null, claudeTags, emptyList()))
        assertEquals("?", modelLabel("", claudeTags, emptyList()))
    }
}
