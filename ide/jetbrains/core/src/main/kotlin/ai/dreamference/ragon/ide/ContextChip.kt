package ai.dreamference.ragon.ide

import javax.swing.JLabel

/**
 * The composer's context chip (spec §4.1): one line naming the active file, the selection and the
 * tab count, beside its switch. Pure, so the wording is tested without an IDE.
 */
object ContextChip {
    const val EMPTY = "No editor context"
    const val OFF = "Off: messages go as plain text"

    /** A label that shows a file name such as `<html>` as it is written. */
    fun newLabel() = JLabel().apply { putClientProperty("html.disable", true) }

    fun describe(context: IdeContext?): String {
        if (context == null) return EMPTY
        val parts = mutableListOf<String>()
        context.activeFile?.let { active ->
            parts.add(active.descriptor.label)
            val ranges = (if (active.selections.isEmpty()) listOf(active.selection) else active.selections).filter { !it.isEmpty }
            if (ranges.isNotEmpty()) {
                val selection = ranges.singleOrNull()
                if (selection == null) {
                    parts.add("${ranges.size} selections")
                } else {
                    val lines = selection.end.line - selection.start.line + if (selection.end.character == 0) 0 else 1
                    parts.add("selection of $lines ${plural(lines, "line")}")
                }
            }
        }
        val tabs = context.openTabs.size
        if (tabs > 0) parts.add("$tabs ${plural(tabs, "tab")}")
        val problems = context.diagnostics.size
        if (problems > 0) parts.add("$problems ${plural(problems, "problem")}")
        return if (parts.isEmpty()) EMPTY else parts.joinToString(" · ")
    }

    private fun plural(n: Int, word: String) = if (n == 1) word else word + "s"
}
