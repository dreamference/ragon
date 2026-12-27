package ai.dreamference.ragon.ide

import java.awt.BorderLayout
import java.awt.Color
import java.awt.Component
import java.awt.Dimension
import java.awt.FlowLayout
import java.awt.Font
import java.awt.Graphics
import java.awt.Insets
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
import javax.swing.border.AbstractBorder
import javax.swing.text.DefaultCaret

/**
 * One approval: what it asks, then Open diff (file changes), Accept and Decline. Long details scroll above the
 * buttons, so the buttons stay in view. Unsaved edits do not turn Accept off: nothing redraws the card on a save,
 * so the coordinator checks the files when Accept is pressed and refuses then. Plain Swing, so tests lay it out without an IDE.
 * The command stands in a frame of its own, and each line of the card's own has a mark before it, which the rest of that
 * line, when it wraps, stands behind: neither can pass for another line of the card.
 */
class ApprovalCard(
    approval: PendingApproval,
    textArea: () -> JTextArea = ::JTextArea,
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

    private val details = CardDetails(ApprovalText.card(approval), textArea)

    init {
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
        details.setSize(width.coerceAtLeast(1), details.height)
        val full = details.preferredSize.height
        val line = getFontMetrics(details.lineFont).height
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

/** Marks where each line of the text begins, so that a line break is not taken for a long line that wraps. */
private class LineStarts(private val around: Int = 0) : AbstractBorder() {
    private fun markWidth(c: Component) = c.getFontMetrics(c.font).stringWidth(MARK)

    override fun getBorderInsets(c: Component, insets: Insets): Insets =
        insets.apply { set(around, around + markWidth(c) + around.coerceAtLeast(2), around, around) }

    override fun paintBorder(c: Component, g: Graphics, x: Int, y: Int, width: Int, height: Int) {
        val area = c as? JTextArea ?: return
        g.font = area.font
        g.color = area.disabledTextColor ?: Color.GRAY
        for (line in 0 until area.lineCount) {
            val top = area.modelToView2D(area.getLineStartOffset(line)) ?: continue
            g.drawString(MARK, x + around, top.y.toInt() + g.fontMetrics.ascent)
        }
    }

    private companion object { const val MARK = "\u203a" }
}

/** The parts of a card, one below the other; every line of the card's own is one text of its own. */
internal class CardDetails(parts: List<ApprovalText.CardPart>, textArea: () -> JTextArea) : JPanel(null), Scrollable {
    /** The text, and the mark before it: only the card's own lines have one. */
    private class Row(val text: JTextArea, val mark: JLabel?)

    private val rows = parts.map { part ->
        val area = textArea().apply {
            (caret as? DefaultCaret)?.updatePolicy = DefaultCaret.NEVER_UPDATE
            isEditable = false
            isOpaque = false
            lineWrap = true
            wrapStyleWord = true
        }
        when (part) {
            is ApprovalText.CardPart.Line -> Row(area.apply { text = part.text; border = if ('\n' in part.text) LineStarts() else null }, JLabel("\u2022"))
            is ApprovalText.CardPart.Command -> Row(area.apply {
                name = COMMAND
                text = part.text
                font = Font(Font.MONOSPACED, Font.PLAIN, font.size)
                border = BorderFactory.createCompoundBorder(
                    BorderFactory.createLineBorder(disabledTextColor ?: Color.GRAY), LineStarts(GAP),
                )
            }, null)
        }
    }

    init {
        isOpaque = false
        for (row in rows) {
            row.mark?.let(::add)
            add(row.text)
        }
    }

    /** The font of the card's own lines. */
    val lineFont: Font get() = rows.first().text.font

    /** Puts every part in its place for this width; the height they take. */
    private fun place(): Int {
        var y = 0
        for ((n, row) in rows.withIndex()) {
            val left = row.mark?.let { it.preferredSize.width + GAP } ?: 0
            val inner = (width - left).coerceAtLeast(1)
            if (n > 0) y += GAP
            row.text.setSize(inner, Short.MAX_VALUE.toInt())
            val height = row.text.preferredSize.height
            row.text.setBounds(left, y, inner, height)
            row.mark?.let { it.setBounds(0, y, left - GAP, it.preferredSize.height) }
            y += height
        }
        return y
    }

    override fun doLayout() { place() }
    override fun getPreferredSize(): Dimension = Dimension(1, place())

    /** The caret of a text that was just made asks to be seen, and the last one would win: a card opens at its start. */
    override fun scrollRectToVisible(area: Rectangle) {
        if (rows.any { it.text.isFocusOwner }) super.scrollRectToVisible(area)
    }

    override fun getPreferredScrollableViewportSize(): Dimension = preferredSize
    override fun getScrollableTracksViewportWidth() = true
    override fun getScrollableTracksViewportHeight() = false
    override fun getScrollableUnitIncrement(visible: Rectangle, orientation: Int, direction: Int) = getFontMetrics(font).height
    override fun getScrollableBlockIncrement(visible: Rectangle, orientation: Int, direction: Int) = visible.height

    companion object {
        /** The name of the text that holds the command. */
        const val COMMAND = "command"
        private const val GAP = 4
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
