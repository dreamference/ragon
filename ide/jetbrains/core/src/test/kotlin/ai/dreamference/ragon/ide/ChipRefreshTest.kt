package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals

/** The line above the message box: what it reads is read off the UI thread, and only one read at a time. */
class ChipRefreshTest {
    private class Rig {
        val background = ArrayList<() -> Unit>()
        val ui = ArrayList<() -> Unit>()
        val shown = ArrayList<String>()
        var editor = "a"
        var described = 0
        val chip = ChipRefresh({ editor }, { described += 1; "line of $it" }, { shown.add(it) }, { background.add(it) }, { ui.add(it) })

        fun finishRead() {
            background.removeAt(0)()
            ui.removeAt(0)()
        }
    }

    @Test fun whatTheLineSaysIsWorkedOutInTheBackground() {
        val rig = Rig()
        rig.chip.refresh()
        assertEquals(0, rig.described, "nothing is read on the thread that asked")
        assertEquals(emptyList(), rig.shown)
        rig.finishRead()
        assertEquals(listOf("line of a"), rig.shown)
    }

    @Test fun aSlowReadIsNotDoubledAndIsFollowedByTheNewestState() {
        val rig = Rig()
        rig.chip.refresh()
        rig.editor = "b"
        rig.chip.refresh()
        rig.chip.refresh()
        assertEquals(1, rig.background.size)
        rig.finishRead()
        rig.finishRead()
        assertEquals(listOf("line of a", "line of b"), rig.shown)
        assertEquals(0, rig.background.size)
    }

    @Test fun whatWasBeingReadIsNotShownAfterItWasDropped() {
        val rig = Rig()
        rig.chip.refresh()
        rig.chip.refresh()
        rig.chip.drop()
        rig.finishRead()
        assertEquals(emptyList(), rig.shown)
        assertEquals(0, rig.background.size)
    }

    @Test fun aReadThatFailsLeavesTheLineAndTheNextOneRuns() {
        val shown = ArrayList<String>()
        var fail = true
        val chip = ChipRefresh({ 1 }, { if (fail) error("no editor") else "ok" }, { shown.add(it) }, { it() }, { it() })
        chip.refresh()
        fail = false
        chip.refresh()
        assertEquals(listOf("ok"), shown)
    }
}
