package ai.dreamference.ragon.ide

/**
 * Editor context: the data model and the exact renderer. A Kotlin port of `ide/vscode/src/context.ts`
 * (spec §4.1): the app-server protocol has no context field, so the context travels as text at the
 * head of the user's message, in Codex's format. Headings, caps and the request delimiter are
 * Codex's byte for byte; the one Ragon addition is the `## Diagnostics:` section (N1), after the
 * open tabs and before the delimiter. Pure: no IDE API, so the shared vectors run without an IDE.
 */
object IdeContextFormat {
    const val MAX_SELECTION_CHARS = 40_000
    const val MAX_OPEN_TABS = 100
    const val MAX_OPEN_TABS_BYTES = 20_000
    const val MAX_DIAGNOSTIC_LINES = 50
    const val MAX_DIAGNOSTIC_CHARS = 8_000
    const val CONTEXT_HEADER = "# Context from my IDE setup:"
    const val REQUEST_DELIMITER = "## My request for Codex:"
}

/** A 0-based position, as the editor reports it. */
data class Position(val line: Int, val character: Int)
data class Range(val start: Position, val end: Position) {
    val isEmpty: Boolean get() = start == end
}
data class FileDescriptor(val label: String, val path: String)
data class ActiveFile(
    val descriptor: FileDescriptor,
    /** The primary selection. */
    val selection: Range,
    /** The text of the primary selection ("" when empty). */
    val activeSelectionContent: String,
    /** Every selection; empty means only [selection] counts. */
    val selections: List<Range> = emptyList(),
)
enum class Severity(val word: String) { ERROR("error"), WARNING("warning") }
data class DiagnosticLine(
    val path: String,
    /** 0-based, printed 1-based. */
    val line: Int,
    val character: Int,
    val severity: Severity,
    val source: String,
    val message: String,
)
data class IdeContext(
    val activeFile: ActiveFile?,
    val openTabs: List<FileDescriptor> = emptyList(),
    val diagnostics: List<DiagnosticLine> = emptyList(),
)

object ContextRenderer {
    private fun byteLength(text: String) = text.toByteArray(Charsets.UTF_8).size
    private fun codePoints(text: String) = text.codePointCount(0, text.length)

    /** The first [max] code points (as Codex counts characters), or null when the text fits. */
    private fun truncateChars(text: String, max: Int): String? =
        if (codePoints(text) <= max) null else text.substring(0, text.offsetByCodePoints(0, max))

    private fun renderRanges(active: ActiveFile): String {
        val source = if (active.selections.isEmpty()) listOf(active.selection) else active.selections
        val ranges = source.filter { !it.isEmpty }
        if (ranges.isEmpty()) return ""
        if (!(active.activeSelectionContent.isEmpty() || ranges.size > 1)) return ""
        val out = StringBuilder(if (ranges.size == 1) "\n## Active selection range:\n" else "\n## Active selection ranges:\n")
        for (r in ranges) {
            out.append("- ${active.descriptor.path}: line ${r.start.line + 1}, column ${r.start.character + 1} to line ${r.end.line + 1}, column ${r.end.character + 1}\n")
        }
        return out.toString()
    }

    private fun renderSelection(active: ActiveFile): String {
        val text = active.activeSelectionContent
        if (text.isEmpty()) return ""
        val cut = truncateChars(text, IdeContextFormat.MAX_SELECTION_CHARS)
        val body = if (cut == null) text else "$cut\n[Selection truncated to ${IdeContextFormat.MAX_SELECTION_CHARS} characters.]\n"
        return "\n## Active selection of the file:\n$body"
    }

    private fun renderTabs(tabs: List<FileDescriptor>): String {
        if (tabs.isEmpty()) return ""
        val out = StringBuilder("\n## Open tabs:\n")
        var rendered = 0
        var bytes = 0
        for (tab in tabs) {
            if (rendered >= IdeContextFormat.MAX_OPEN_TABS) break
            val line = "- ${tab.label}: ${tab.path}\n"
            if (bytes + byteLength(line) > IdeContextFormat.MAX_OPEN_TABS_BYTES) break
            out.append(line)
            rendered += 1
            bytes += byteLength(line)
        }
        val omitted = tabs.size - rendered
        if (omitted > 0) out.append("[$omitted open tabs omitted.]\n")
        return out.toString()
    }

    private val lineBreaks = Regex("\\s*\\r?\\n\\s*")

    /** N1: errors first, at most 50 lines and 8,000 characters. */
    private fun renderDiagnostics(diagnostics: List<DiagnosticLine>): String {
        if (diagnostics.isEmpty()) return ""
        val ordered = diagnostics.filter { it.severity == Severity.ERROR } + diagnostics.filter { it.severity == Severity.WARNING }
        val out = StringBuilder("\n## Diagnostics:\n")
        var rendered = 0
        var chars = 0
        for (d in ordered) {
            val source = if (d.source.isEmpty()) "" else " ${d.source}"
            val message = d.message.replace(lineBreaks, " ").trim()
            val line = "- ${d.path}:${d.line + 1}:${d.character + 1} ${d.severity.word}$source: $message\n"
            val length = codePoints(line)
            if (rendered >= IdeContextFormat.MAX_DIAGNOSTIC_LINES || chars + length > IdeContextFormat.MAX_DIAGNOSTIC_CHARS) break
            out.append(line)
            rendered += 1
            chars += length
        }
        val omitted = ordered.size - rendered
        if (omitted > 0) out.append("[$omitted diagnostics omitted.]\n")
        return out.toString()
    }

    /** The context block, or null when there is nothing to say (no editor open). */
    fun render(context: IdeContext): String? {
        val section = StringBuilder()
        context.activeFile?.let {
            section.append("\n## Active file: ${it.descriptor.path}\n")
            section.append(renderRanges(it))
            section.append(renderSelection(it))
        }
        section.append(renderTabs(context.openTabs))
        section.append(renderDiagnostics(context.diagnostics))
        return if (section.isEmpty()) null else "${IdeContextFormat.CONTEXT_HEADER}\n$section"
    }

    /** The text of the `UserInput::Text` item: the block, the delimiter, then what the user typed. */
    fun apply(context: IdeContext?, request: String): String {
        val block = context?.let(::render) ?: return request
        return "$block\n${IdeContextFormat.REQUEST_DELIMITER}\n$request"
    }

    /** Reads a context from the vectors' JSON shape (and from tests). */
    fun fromJson(value: Any?): IdeContext {
        val o = Json.asObject(value)!!
        fun pos(v: Any?) = Json.asObject(v)!!.let { Position((it["line"] as Number).toInt(), (it["character"] as Number).toInt()) }
        fun range(v: Any?) = Json.asObject(v)!!.let { Range(pos(it["start"]), pos(it["end"])) }
        fun desc(v: Any?) = Json.asObject(v)!!.let { FileDescriptor(it["label"] as String, it["path"] as String) }
        val active = Json.asObject(o["activeFile"])?.let {
            ActiveFile(desc(it["descriptor"]), range(it["selection"]), it["activeSelectionContent"] as String, (it["selections"] as List<*>).map(::range))
        }
        val tabs = (o["openTabs"] as List<*>).map(::desc)
        val diags = (o["diagnostics"] as List<*>).map {
            val d = Json.asObject(it)!!
            DiagnosticLine(d["path"] as String, (d["line"] as Number).toInt(), (d["character"] as Number).toInt(),
                if (d["severity"] == "error") Severity.ERROR else Severity.WARNING, d["source"] as String, d["message"] as String)
        }
        return IdeContext(active, tabs, diags)
    }
}

/** Puts the context block at the head of a `turn/start` message's first text item; any other message is returned as it is. */
object ContextInjector {
    fun inject(message: Any?, context: IdeContext?): Any? {
        val root = Json.asObject(message) ?: return message
        if (root["method"] != "turn/start" || context == null) return message
        val copy = Json.copy(root) as MutableMap<String, Any?>
        val params = copy["params"] as? MutableMap<String, Any?> ?: return message
        val input = params["input"] as? List<*> ?: return message
        val items = input.toMutableList()
        val at = items.indexOfFirst { (it as? Map<*, *>)?.get("type") == "text" && (it["text"] is String) }
        if (at < 0) return message
        val item = (items[at] as Map<*, *>).entries.associate { (k, v) -> k as String to v }.toMutableMap()
        val text = item["text"] as String
        val applied = ContextRenderer.apply(context, text)
        if (applied == text) return message
        item["text"] = applied
        // The text elements index into the user's own text, which now sits after the block; they no longer apply.
        item["text_elements"] = emptyList<Any?>()
        items[at] = item
        params["input"] = items
        return copy
    }
}
