package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class UnifiedDiffTest {
    private val base = "one\ntwo\nthree\n"
    private val diff = "--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"
    private fun ok(o: PatchOutcome) = (o as PatchOutcome.Ok).content

    @Test fun forwardAndReverseRoundTrip() {
        assertEquals("one\nTWO\nthree\n", ok(UnifiedDiff.apply(base, diff)))
        assertEquals(base, ok(UnifiedDiff.applyReverse("one\nTWO\nthree\n", diff)))
    }

    @Test fun mismatchedContextFails() {
        assertTrue(UnifiedDiff.apply("one\nXX\nthree\n", diff) is PatchOutcome.Failed)
        assertTrue(UnifiedDiff.applyReverse(base, diff) is PatchOutcome.Failed)
    }

    @Test fun crlfIsKept() {
        assertEquals("one\r\nTWO\r\nthree\r\n", ok(UnifiedDiff.apply("one\r\ntwo\r\nthree\r\n", diff)))
    }

    @Test fun streamingChunkAppliesByAnchor() {
        assertEquals("one\nTWO\nthree\n", ok(UnifiedDiff.apply(base, "@@\n one\n-two\n+TWO\n")))
    }

    @Test fun addDeleteAndMove() {
        val add = FileUpdateChange("n.txt", PatchKind.Add, "@@ -0,0 +1,2 @@\n+a\n+b\n")
        assertEquals("a\nb\n", ok(UnifiedDiff.applyForward(null, add)))
        assertEquals("", ok(UnifiedDiff.applyReverse("a\nb\n", add)))
        assertTrue(UnifiedDiff.applyReverse("a\nCHANGED\n", add) is PatchOutcome.Failed)
        val del = FileUpdateChange("n.txt", PatchKind.Delete, "@@ -1,2 +0,0 @@\n-a\n-b\n")
        assertEquals("", ok(UnifiedDiff.applyForward("a\nb\n", del)))
        assertEquals("a\nb\n", ok(UnifiedDiff.applyReverse(null, del)))
        assertTrue(UnifiedDiff.applyReverse("exists", del) is PatchOutcome.Failed)
        val mv = FileUpdateChange("a", PatchKind.Update("b"), diff + "\n\nMoved to: b")
        assertEquals("one\nTWO\nthree\n", ok(UnifiedDiff.applyForward(base, mv)))
    }

    @Test fun noNewlineAtEndIsHonoured() {
        val d = "@@ -1,1 +1,1 @@\n-a\n\\ No newline at end of file\n+b\n\\ No newline at end of file\n"
        assertEquals("b", ok(UnifiedDiff.apply("a", d)))
        assertTrue(UnifiedDiff.apply("a\n", d) is PatchOutcome.Failed)
    }

    @Test fun garbageIsRefused() {
        assertTrue(UnifiedDiff.apply(base, "") is PatchOutcome.Failed)
        assertTrue(UnifiedDiff.apply(base, "nonsense") is PatchOutcome.Failed)
    }
}
