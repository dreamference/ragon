package ai.dreamference.ragon.ide

import java.awt.BorderLayout
import java.awt.Dimension
import javax.swing.JComponent
import javax.swing.JPanel
import javax.swing.JScrollPane
import javax.swing.JTextArea
import javax.swing.SwingUtilities
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** The panel's own card and layout, laid out and pressed without an IDE or a display. */
class ApprovalCardTest {
    /** One per test: TestNG runs every test of a class on the same instance. */
    private class Rig {
        private val files = object : FileSystemReader {
            override fun readText(path: String): String? = "a\nb\n"
            override fun realpath(path: String): String? = path
            override fun isSymlink(path: String) = false
        }
        val dirty = HashSet<String>()
        val sent = ArrayList<Pair<Any, Any>>()
        val coordinator = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean = sent.add(id to decision)
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
            },
            object : BufferState { override fun isDirty(fsPath: String) = fsPath in dirty },
            { listOf(whole("/work/p")) }, files,
        )
        // The server says where a thread works when it starts.
        init { coordinator.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to whole("/work/p"))))) }
    }

    private fun onEdt(block: () -> Unit) {
        var failure: Throwable? = null
        SwingUtilities.invokeAndWait { try { block() } catch (t: Throwable) { failure = t } }
        failure?.let { throw it }
    }

    private fun command(lines: Int, id: Int = 1) = PendingApproval(
        ApprovalKind.COMMAND, id, "th", "t1", "c$id", null,
        command = (1..lines).joinToString("\n") { "line $it" }, cwd = whole("/work/p"),
    )

    /** The tool window around the pane: the status line above, the composer below. */
    private fun window(width: Int, height: Int, cards: List<JComponent>): ApprovalsPane {
        val pane = ApprovalsPane(JScrollPane(JTextArea()))
        val root = JPanel(BorderLayout())
        root.add(JPanel().apply { preferredSize = Dimension(1, 40) }, BorderLayout.NORTH)
        root.add(pane, BorderLayout.CENTER)
        root.add(JScrollPane(JTextArea(3, 32)), BorderLayout.SOUTH)
        pane.showRows(cards)
        root.setSize(width, height)
        repeat(3) { lay(root) }
        return pane
    }

    private fun assertInView(what: String, c: JComponent) {
        assertTrue(c.width > 0 && c.height > 0, "$what has no size")
        assertEquals(Dimension(c.width, c.height), c.visibleRect.size, "$what is cut off")
    }

    @Test fun aCardDrawnOverUnsavedEditsIsAcceptedOnceTheFileIsSaved() = onEdt {
        val rig = Rig()
        val change = mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+B\n")
        val ids = mapOf("threadId" to "th", "turnId" to "t1")
        rig.coordinator.handleServerMessage(mapOf("method" to "item/started", "params" to ids + ("item" to
            mapOf("type" to "fileChange", "id" to "i1", "status" to "inProgress", "changes" to listOf(change)))))
        rig.coordinator.handleServerMessage(mapOf("id" to 7, "method" to "item/fileChange/requestApproval", "params" to ids + ("itemId" to "i1")))
        rig.dirty.add(whole("/work/p/f.txt"))
        val shown = rig.coordinator.pendingFileApprovals().single()
        val answers = ArrayList<AnswerResult>()
        val card = ApprovalCard(shown) { answers.add(rig.coordinator.answerFileChange(shown, it)) }
        assertEquals(ApprovalText.saveOrRevertFirst("f.txt"), cardLines(shown).first())

        card.accept.doClick()
        assertEquals("dirtyBuffer", (answers.single() as AnswerResult.Lost).reason)
        assertTrue(rig.sent.isEmpty())

        rig.dirty.clear()   // saved: no event reaches the panel, so this is still the same card
        card.accept.doClick()
        assertTrue(answers.last() is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), rig.sent)
    }

    @Test fun acceptStaysOffWithoutTheChangeDetails() = onEdt {
        val rig = Rig()
        rig.coordinator.handleServerMessage(mapOf("id" to 7, "method" to "item/fileChange/requestApproval",
            "params" to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1")))
        val card = ApprovalCard(rig.coordinator.pendingFileApprovals().single()) { }
        assertFalse(card.accept.isEnabled)
        assertTrue(card.decline.isEnabled)
    }

    @Test fun aLongCommandLeavesItsButtonsInView() = onEdt {
        for ((width, height) in listOf(420 to 900, 420 to 600, 1200 to 300)) for (lines in listOf(1, 10, 30, 60, 600)) {
            val card = ApprovalCard(command(lines)) { }
            window(width, height, listOf(card))
            assertInView("Accept at ${width}x$height with $lines lines", card.accept)
            assertInView("Decline at ${width}x$height with $lines lines", card.decline)
        }
    }

    @Test fun aLongUnbrokenCommandWrapsAndLeavesItsButtonsInView() = onEdt {
        val card = ApprovalCard(command(1).copy(command = "x".repeat(8000))) { }
        window(420, 600, listOf(card))
        assertInView("Accept", card.accept)
        assertInView("the scroll hint", card.more)
    }

    @Test fun aLongCommandOpensAtItsStartAndScrollsToItsEnd() {
        lateinit var card: ApprovalCard
        onEdt {
            card = ApprovalCard(command(60)) { }
            window(420, 900, listOf(card))
        }
        // A new text asks for its caret to be seen only after it was made: let that run.
        onEdt {
            assertInView("the scroll hint", card.more)
            assertEquals(0, card.scroll.viewport.viewPosition.y)
            assertTrue(areasOf(card).all { it.caretPosition == 0 })
            // Nor does a text further down move the card when nobody is in it.
            areasOf(card).last().scrollRectToVisible(java.awt.Rectangle(0, 0, 1, 1))
            assertEquals(0, card.scroll.viewport.viewPosition.y)
            assertTrue(textOf(card).contains("line 60\nWorking directory: ${whole("/work/p")}"))
            val bar = card.scroll.verticalScrollBar
            assertTrue(bar.isVisible)
            bar.value = bar.maximum
            assertEquals(card.scroll.viewport.view.height, card.scroll.viewport.viewPosition.y + card.scroll.viewport.height)
            assertInView("the last line", areasOf(card).last())
        }
    }

    @Test fun aShortCommandIsShownWhole() = onEdt {
        val card = ApprovalCard(command(2)) { }
        window(420, 600, listOf(card))
        assertFalse(card.more.isVisible)
        assertInView("the details", card.scroll.viewport.view as JComponent)
    }

    @Test fun severalApprovalsKeepTheFirstInViewAndScrollToTheLast() = onEdt {
        val cards = (1..6).map { ApprovalCard(command(60, it)) { } }
        val pane = window(420, 600, cards)
        assertInView("the first Accept", cards.first().accept)
        assertTrue(cards.last().accept.visibleRect.isEmpty)
        pane.area.verticalScrollBar.apply { value = maximum }
        assertInView("the last Accept", cards.last().accept)
        assertInView("the last Decline", cards.last().decline)
    }
}
