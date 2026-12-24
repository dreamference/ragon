package ai.dreamference.ragon.ide

import javax.swing.JLabel

/**
 * The composer's context chip (spec §4.1): one line naming the active file, the selection and the
 * tab count, beside its switch. Pure, so the wording is tested without an IDE.
 */
object ContextChip {
    val EMPTY get() = Messages.text("contextNone")
    val OFF get() = Messages.text("contextOff")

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
                    parts.add(count("contextSelections", ranges.size))
                } else {
                    val lines = selection.end.line - selection.start.line + if (selection.end.character == 0) 0 else 1
                    parts.add(count("contextLines", lines))
                }
            }
        }
        val tabs = context.openTabs.size
        if (tabs > 0) parts.add(count("contextTabs", tabs))
        val problems = context.diagnostics.size
        if (problems > 0) parts.add(count("contextProblems", problems))
        return if (parts.isEmpty()) EMPTY else parts.joinToString(" · ")
    }

    /** "Tabs: 3" and not "3 tabs": languages differ in how many plural forms they have. */
    private fun count(key: String, n: Int) = Messages.text(key, "count" to n.toString())
}
