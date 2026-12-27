package ai.dreamference.ragon.ide

import java.awt.Component
import java.awt.Container
import java.io.File
import javax.swing.JLabel
import javax.swing.JTextArea

/** The repository root: the Gradle test task passes it, so the tests read the same policy and vectors as every other implementation. */
fun repoRoot(): File = File(System.getProperty("ragon.repo") ?: error("ragon.repo is not set")).canonicalFile

/**
 * `path`, written with slashes from the root, as a whole path of the system the tests run on: on Windows one without its
 * drive is no whole path, and names no folder. On Linux and macOS it is the text as written.
 */
fun whole(path: String): String = File("").absoluteFile.toPath().root.toString() + path.removePrefix("/").replace('/', File.separatorChar)

fun obj(vararg pairs: Pair<String, Any?>): JsonObject = LinkedHashMap<String, Any?>().also { m -> pairs.forEach { (k, v) -> m[k] = v } }

private fun inside(c: Component): List<Component> = listOf(c) + (c as? Container)?.components.orEmpty().flatMap(::inside)

/** The texts the drawn card shows, from top to bottom. */
fun areasOf(card: ApprovalCard): List<JTextArea> = inside(card.scroll.viewport.view).filterIsInstance<JTextArea>()

/** Whether a text of the card is the frame that holds the command. */
fun isCommand(area: JTextArea) = area.name == "command"

fun textOf(card: ApprovalCard): String = areasOf(card).joinToString("\n") { it.text }

/** What the drawn card of a request shows: each line of the card's own, and a command in its frame between the brackets. */
fun cardLines(approval: PendingApproval): List<String> =
    areasOf(ApprovalCard(approval) {}).flatMap { if (isCommand(it)) listOf("\u27e6${it.text}\u27e7") else it.text.lines() }

/** The marks before the card's own lines. */
fun marksOf(card: ApprovalCard): List<JLabel> = inside(card.scroll.viewport.view).filterIsInstance<JLabel>()

fun lay(c: Container) {
    c.doLayout()
    c.components.forEach { if (it is Container) lay(it) }
}
