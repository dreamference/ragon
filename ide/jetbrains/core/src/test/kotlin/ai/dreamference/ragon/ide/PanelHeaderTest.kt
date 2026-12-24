package ai.dreamference.ragon.ide

import java.awt.BorderLayout
import java.awt.Container
import java.awt.Dimension
import javax.swing.JButton
import javax.swing.JLabel
import javax.swing.JPanel
import javax.swing.SwingUtilities
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** The tool window's top at several widths, without an IDE or a display. */
class PanelHeaderTest {
    private fun lay(c: Container) {
        c.doLayout()
        c.components.forEach { if (it is Container) lay(it) }
    }

    @Test fun everyButtonIsWhollyVisibleAtEveryWidthAndAfterAResize() {
        SwingUtilities.invokeAndWait {
            val buttons = (1..4).map { n -> JButton("b$n").apply { preferredSize = Dimension(150, 28) } }
            buttons[3].isVisible = false
            val window = JPanel(BorderLayout())
            window.add(PanelHeader(JLabel("a status"), buttons, JLabel("help")), BorderLayout.NORTH)
            window.add(JPanel(), BorderLayout.CENTER)
            val rows = ArrayList<Int>()
            for (width in listOf(330, 700, 170, 330)) {
                window.setSize(width, 600)
                lay(window)
                val shown = buttons.filter { it.isVisible }
                for (b in shown) {
                    assertTrue(b.y + b.height <= b.parent.height, "${b.text} is cut off at $width: ${b.bounds} in ${b.parent.size}")
                    assertTrue(b.x + b.width <= b.parent.width, "${b.text} is cut off at $width: ${b.bounds} in ${b.parent.size}")
                }
                rows.add(shown.map { it.y }.toSet().size)
            }
            assertEquals(listOf(2, 1, 3, 2), rows)
        }
    }
}
