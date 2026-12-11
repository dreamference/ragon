package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class ContextChipTest {
    private fun file(label: String) = FileDescriptor(label, "/p/$label")
    private fun pos(l: Int, c: Int) = Position(l, c)

    @Test fun theChipNamesTheFileTheSelectionAndTheTabs() {
        val active = ActiveFile(file("a.kt"), Range(pos(2, 0), pos(4, 3)), "x")
        val ctx = IdeContext(active, listOf(file("a.kt"), file("b.kt")), emptyList())
        assertEquals("a.kt · selection of 3 lines · 2 tabs", ContextChip.describe(ctx))
    }

    @Test fun refreshingADisabledChipDoesNotReadTheEditor() {
        assertEquals(false, ContextChip.capture(false) { error("editor read with chip off") }.enabled)
    }

    @Test fun labelDisplaysTheFilenameLiterally() {
        val label = ContextChip.newLabel()
        val filename = "<html><b>context</b>"
        label.text = filename
        assertEquals(filename, label.text)
        assertNull(label.getClientProperty(javax.swing.plaf.basic.BasicHTML.propertyKey))
    }

    @Test fun exclusiveEndAtStartOfNextLineCountsOneLine() {
        val active = ActiveFile(file("a.kt"), Range(pos(2, 0), pos(3, 0)), "x\n")
        assertEquals("a.kt · selection of 1 line", ContextChip.describe(IdeContext(active)))
    }

    @Test fun anEmptySelectionAndOneTabReadSingular() {
        val active = ActiveFile(file("a.kt"), Range(pos(1, 1), pos(1, 1)), "")
        assertEquals("a.kt · 1 tab", ContextChip.describe(IdeContext(active, listOf(file("a.kt")))))
    }

    @Test fun manySelectionsAndProblemsAreCounted() {
        val r = Range(pos(0, 0), pos(0, 2))
        val active = ActiveFile(file("a.kt"), r, "ab", listOf(r, Range(pos(3, 0), pos(3, 1))))
        val d = DiagnosticLine("a.kt", 0, 0, Severity.ERROR, "s", "m")
        assertEquals("a.kt · 2 selections · 1 problem", ContextChip.describe(IdeContext(active, emptyList(), listOf(d))))
    }

    @Test fun nothingToShowSaysSo() {
        assertEquals(ContextChip.EMPTY, ContextChip.describe(null))
        assertEquals(ContextChip.EMPTY, ContextChip.describe(IdeContext(null)))
    }

    @Test fun offSendsNoContextSoTheMessageStaysPlain() {
        val ctx = IdeContext(ActiveFile(file("a.kt"), Range(pos(0, 0), pos(0, 0)), ""))
        assertNull(ContextChip.of(ctx, false).apply(ctx))
        assertEquals(ctx, ContextChip.of(ctx, true).apply(ctx))
    }
}
