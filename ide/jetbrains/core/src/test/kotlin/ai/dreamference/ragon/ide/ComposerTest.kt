package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ComposerTest {
    private val context = IdeContext(ActiveFile(FileDescriptor("a.kt", "a.kt"), Range(Position(0, 0), Position(0, 3)), "abc", listOf(Range(Position(0, 0), Position(0, 3)))), emptyList(), emptyList())

    @Test fun chipOffSendsPlainTextAndNeverReadsTheEditor() {
        val chip = ComposerContext(false)
        var reads = 0
        val message = ComposerContext.turn(1, "t1", "hello")
        val sent = chip.apply(message) { reads++; context }
        assertEquals(0, reads)
        assertSame(message, sent)
        val text = (((sent as Map<*, *>)["params"] as Map<*, *>)["input"] as List<*>)[0] as Map<*, *>
        assertEquals("hello", text["text"])
    }

    @Test fun chipOnReadsOnceAndPutsTheBlockInFront() {
        val chip = ComposerContext()
        assertTrue(chip.enabled)
        var reads = 0
        val sent = chip.apply(ComposerContext.turn(1, "t1", "hello")) { reads++; context }
        assertEquals(1, reads)
        val text = ((((sent as Map<*, *>)["params"] as Map<*, *>)["input"] as List<*>)[0] as Map<*, *>)["text"] as String
        assertTrue(text.startsWith(IdeContextFormat.CONTEXT_HEADER))
        assertTrue(text.endsWith("hello"))
        chip.enabled = false
        val again = chip.apply(ComposerContext.turn(2, "t1", "x")) { reads++; context }
        assertEquals(1, reads)
        assertFalse(((((again as Map<*, *>)["params"] as Map<*, *>)["input"] as List<*>)[0] as Map<*, *>)["text"].toString().contains("IDE"))
    }

    private class Fake(val name: String, val selection: Boolean)

    @Test fun onlyVisibleEditorsWithASelectionAreSources() {
        val active = Fake("active", false)
        val hiddenTab = Fake("hidden-with-selection", true) // a background tab: not in the visible list
        val visibleSplit = Fake("split-with-selection", true)
        val visiblePlain = Fake("split-no-selection", false)
        val picked = ContextSources.select(active, listOf(active, visibleSplit, visiblePlain)) { it.selection }
        assertEquals(listOf(active, visibleSplit), picked)
        assertFalse(picked.contains(hiddenTab))
        assertEquals(listOf(visibleSplit), ContextSources.select(null, listOf(visibleSplit, visiblePlain)) { it.selection })
    }
}
