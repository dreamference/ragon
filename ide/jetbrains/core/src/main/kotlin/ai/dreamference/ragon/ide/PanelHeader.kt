package ai.dreamference.ragon.ide

import java.awt.BorderLayout
import java.awt.Dimension
import java.awt.FlowLayout
import javax.swing.JComponent
import javax.swing.JPanel

/**
 * The top of the tool window: the status, the buttons, the help. The buttons wrap where the window is
 * narrow, and the header asks for the height of all their rows: a `FlowLayout` wraps too, but asks for
 * the height of one row, which cut the others off (tracker #1419).
 */
class PanelHeader(private val status: JComponent, buttons: List<JComponent>, private val help: JComponent) : JPanel(BorderLayout()) {
    private val flow = FlowLayout(FlowLayout.LEADING)
    private val row = JPanel(flow)

    init {
        buttons.forEach(row::add)
        add(status, BorderLayout.NORTH)
        add(row, BorderLayout.CENTER)
        add(help, BorderLayout.SOUTH)
    }

    /** From the window's width of now: this panel still has its old one when the window asks. */
    override fun getPreferredSize(): Dimension {
        val natural = super.getPreferredSize()
        val width = parent?.width?.takeIf { it > 0 } ?: return natural
        return Dimension(natural.width, status.preferredSize.height + rowsHeight(width) + help.preferredSize.height)
    }

    /** The height of the buttons in `FlowLayout`'s own rows at [width]. */
    private fun rowsHeight(width: Int): Int {
        val room = width - 2 * flow.hgap
        var x = 0
        var tallest = 0
        var height = 2 * flow.vgap
        for (size in row.components.filter { it.isVisible }.map { it.preferredSize }) {
            if (x > 0 && x + flow.hgap + size.width > room) {
                height += tallest + flow.vgap
                x = 0
                tallest = 0
            }
            x += size.width + if (x > 0) flow.hgap else 0
            tallest = maxOf(tallest, size.height)
        }
        return height + tallest
    }
}
