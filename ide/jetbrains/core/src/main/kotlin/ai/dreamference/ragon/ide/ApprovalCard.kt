package ai.dreamference.ragon.ide

import java.awt.BorderLayout
import java.awt.Component
import java.awt.Dimension
import java.awt.FlowLayout
import java.awt.Rectangle
import javax.swing.BorderFactory
import javax.swing.BoxLayout
import javax.swing.JButton
import javax.swing.JComponent
import javax.swing.JLabel
import javax.swing.JPanel
import javax.swing.JScrollPane
import javax.swing.JTextArea
import javax.swing.ScrollPaneConstants
import javax.swing.Scrollable

/**
 * One approval: what it asks, then Open diff (file changes), Accept and Decline. Long details scroll above the
 * buttons, so the buttons stay in view. Unsaved edits do not turn Accept off: nothing redraws the card on a save,
 * so the coordinator checks the files when Accept is pressed and refuses then. Plain Swing, so tests lay it out without an IDE.
 */
class ApprovalCard(
    approval: PendingApproval,
    private val details: JTextArea = JTextArea(),
    scrollPane: (Component) -> JScrollPane = { JScrollPane(it) },
    onDiff: () -> Unit = {},
    onAnswer: (String) -> Unit,
) : JPanel(BorderLayout()) {
    val accept = JButton(Messages.text("accept"))
    val decline = JButton(Messages.text("decline"))
    val more = JLabel(ApprovalText.MORE_DETAILS)
    val scroll: JScrollPane
    private val footer = JPanel(BorderLayout())
    private val buttons = JPanel(FlowLayout(FlowLayout.LEFT))

    init {
        details.apply {
            text = ApprovalText.cardLines(approval).joinToString("\n")
            isEditable = false
            isOpaque = false
            lineWrap = true
            wrapStyleWord = true
            caretPosition = 0   // a long command opens at its start, not its end
        }
        scroll = scrollPane(details).apply {
            horizontalScrollBarPolicy = ScrollPaneConstants.HORIZONTAL_SCROLLBAR_NEVER
            border = BorderFactory.createEmptyBorder()
            isOpaque = false
            viewport.isOpaque = false
        }
        accept.isEnabled = !approval.acceptDisabled
        accept.addActionListener { onAnswer("accept") }
        decline.addActionListener { onAnswer("decline") }
        if (approval.kind == ApprovalKind.FILE_CHANGE) {
            buttons.add(JButton(Messages.text("openDiff")).apply { addActionListener { onDiff() } })
        }
        buttons.add(accept)
        buttons.add(decline)
        more.isVisible = false
        footer.add(more, BorderLayout.NORTH)
        footer.add(buttons, BorderLayout.CENTER)
        add(scroll, BorderLayout.CENTER)
        add(footer, BorderLayout.SOUTH)
    }

    /** Sizes the details for a card `width` wide: at most `MAX_LINES`, and fewer when the card would pass `height`. */
    internal fun fit(width: Int, height: Int) {
        details.setSize(width.coerceAtLeast(1), Short.MAX_VALUE.toInt())
        val full = details.preferredSize.height
        val line = details.getFontMetrics(details.font).height
        var room = minOf(line * MAX_LINES, height - buttons.preferredSize.height)
        more.isVisible = full > room
        if (more.isVisible) room = minOf(room, height - buttons.preferredSize.height - more.preferredSize.height)
        scroll.preferredSize = Dimension(1, minOf(full, room.coerceAtLeast(line)))
        footer.invalidate()
        scroll.invalidate()
        invalidate()
    }

    companion object {
        const val MAX_LINES = 8
    }
}

/**
 * The approvals above the log. They take the height they need up to half of the pane, or what the first one needs
 * when that is more; the rest scroll.
 */
class ApprovalsPane(
    private val log: JComponent,
    scrollPane: (Component) -> JScrollPane = { JScrollPane(it) },
) : JPanel(null) {
    private class Rows : JPanel(), Scrollable {
        init { layout = BoxLayout(this, BoxLayout.Y_AXIS) }
        override fun getPreferredScrollableViewportSize(): Dimension = preferredSize
        override fun getScrollableTracksViewportWidth() = true
        override fun getScrollableTracksViewportHeight() = false
        override fun getScrollableUnitIncrement(visible: Rectangle, orientation: Int, direction: Int) =
            getFontMetrics(font).height
        override fun getScrollableBlockIncrement(visible: Rectangle, orientation: Int, direction: Int) = visible.height
    }

    private val rows = Rows()
    val area: JScrollPane = scrollPane(rows).apply {
        horizontalScrollBarPolicy = ScrollPaneConstants.HORIZONTAL_SCROLLBAR_NEVER
        border = BorderFactory.createEmptyBorder()
    }

    init {
        add(area)
        add(log)
    }

    fun showRows(components: List<JComponent>) {
        rows.removeAll()
        components.forEach { rows.add(it) }
        rows.revalidate()
        revalidate()   // the scroll pane stops the call above, and the split with the log changes too
        repaint()
    }

    override fun doLayout() {
        // Room for the scroll bar is always left out, so its appearance never makes a card taller than measured.
        val inner = width - area.verticalScrollBar.preferredSize.width
        rows.components.forEach { (it as? ApprovalCard)?.fit(inner, height) }
        rows.invalidate()
        val first = if (rows.componentCount == 0) 0 else rows.getComponent(0).preferredSize.height
        val taken = minOf(rows.preferredSize.height, maxOf(height / 2, minOf(first, height)))
        area.setBounds(0, 0, width, taken)
        log.setBounds(0, taken, width, height - taken)
    }
}
