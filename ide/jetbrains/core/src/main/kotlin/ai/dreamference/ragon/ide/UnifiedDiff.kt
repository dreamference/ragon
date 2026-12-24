package ai.dreamference.ragon.ide

/** The kind of one `fileChange` entry (`add`, `delete`, or `update` with an optional move target). */
sealed interface PatchKind {
    data object Add : PatchKind
    data object Delete : PatchKind
    data class Update(val movePath: String? = null) : PatchKind
}

/** One `{ path, kind, diff }` of a `fileChange` item. */
data class FileUpdateChange(val path: String, val kind: PatchKind, val diff: String)

/** The text a patch gives, or why it does not apply. */
sealed interface PatchOutcome {
    data class Ok(val content: String) : PatchOutcome
    data class Failed(val reason: String) : PatchOutcome
}

private data class Op(val kind: Char, val text: String, var noEol: Boolean = false) // kind: ' ', '-', '+'

private sealed interface Hunk {
    val ops: List<Op>
    data class Numbered(val oldStart: Int, val oldCount: Int, val newStart: Int, val newCount: Int, override val ops: List<Op>) : Hunk
    data class Context(val changeContext: String?, val isEndOfFile: Boolean, override val ops: List<Op>) : Hunk
}

private sealed interface Parsed {
    data class Ok(val hunks: List<Hunk>) : Parsed
    data class Bad(val reason: String) : Parsed
}

private class Split(val lines: List<String>, val eol: String, val trailingNewline: Boolean)

/**
 * Unified-diff application, the port of `ide/vscode/src/diff.ts`: standard numbered hunks and the
 * `@@` streaming chunks `ragon app-server` sends, forward (the proposed text) and in reverse (the
 * text before an applied change, and the undo of a turn). Pure; nothing here touches a file.
 */
object UnifiedDiff {
    private val PREAMBLE = Regex(
        "^(?:diff --git |index |new file mode |deleted file mode |old mode |new mode |similarity index |dissimilarity index |rename from |rename to |copy from |copy to |--- |\\+\\+\\+ )",
    )
    private val NUMBERED = Regex("^@@ -(\\d+)(?:,(\\d+))? \\+(\\d+)(?:,(\\d+))? @@(?: .*)?$")
    private val CONTEXT = Regex("^@@(?:\\s+(.*))?$")

    fun moveTargetOf(kind: PatchKind): String? = (kind as? PatchKind.Update)?.movePath?.takeIf { it.isNotEmpty() }

    private fun stripMoveFooter(diff: String, target: String?): String {
        if (target == null) return diff
        val footer = "\n\nMoved to: $target"
        return when {
            diff.endsWith(footer) -> diff.dropLast(footer.length)
            diff.endsWith("$footer\n") -> diff.dropLast(footer.length + 1)
            else -> diff
        }
    }

    private fun split(raw: String): Split {
        val hasCrlf = raw.contains("\r\n")
        val hasBareLf = Regex("(?:^|[^\r])\n").containsMatchIn(raw)
        val eol = if (hasCrlf && !hasBareLf) "\r\n" else "\n"
        val n = raw.replace("\r\n", "\n")
        if (n.isEmpty()) return Split(emptyList(), eol, false)
        return if (n.endsWith("\n")) Split(n.dropLast(1).split("\n"), eol, true) else Split(n.split("\n"), eol, false)
    }

    private fun join(lines: List<String>, eol: String, trailing: Boolean): String {
        if (lines.isEmpty()) return ""
        val body = lines.joinToString(eol)
        return if (trailing) body + eol else body
    }

    private fun rawLines(diff: String): List<String> {
        val n = diff.replace("\r\n", "\n")
        if (n.isEmpty()) return emptyList()
        return if (n.endsWith("\n")) n.dropLast(1).split("\n") else n.split("\n")
    }

    private fun singleSide(diff: String, prefix: Char): Boolean {
        val lines = rawLines(diff)
        if (lines.isEmpty()) return false
        var i = 0
        while (i < lines.size && PREAMBLE.containsMatchIn(lines[i])) i++
        if (i >= lines.size || !NUMBERED.matches(lines[i])) return false
        var sawHunk = false
        while (i < lines.size) {
            val line = lines[i]
            if (NUMBERED.matches(line)) { sawHunk = true; i++; continue }
            if (line.startsWith(prefix) || line.startsWith("\\")) { i++; continue }
            return false
        }
        return sawHunk
    }

    private fun parse(diff: String): Parsed {
        val lines = rawLines(diff)
        if (lines.isEmpty()) return Parsed.Bad(Messages.text("patchEmptyDiff"))
        val hunks = ArrayList<Hunk>()
        var i = 0
        while (i < lines.size && PREAMBLE.containsMatchIn(lines[i])) i++
        if (i >= lines.size) return Parsed.Bad(Messages.text("patchHeadersWithoutHunks"))
        while (i < lines.size) {
            val header = lines[i]
            val numbered = NUMBERED.matchEntire(header)
            if (numbered != null) {
                val g = numbered.groupValues
                val oldStart = g[1].toInt()
                val oldCount = if (g[2].isEmpty()) 1 else g[2].toInt()
                val newStart = g[3].toInt()
                val newCount = if (g[4].isEmpty()) 1 else g[4].toInt()
                val ops = ArrayList<Op>()
                var oldRem = oldCount
                var newRem = newCount
                var last: Char? = null
                i++
                while (i < lines.size && (oldRem > 0 || newRem > 0 || lines[i].startsWith("\\"))) {
                    val line = lines[i]
                    if (line.startsWith("\\")) {
                        val k = last ?: return Parsed.Bad(Messages.text("patchUnexpectedNoNewlineMarker"))
                        if (ops.isEmpty()) return Parsed.Bad(Messages.text("patchUnexpectedNoNewlineMarker"))
                        if (k == ' ') ops.last().noEol = true
                        else {
                            for (b in ops.indices.reversed()) {
                                if (ops[b].kind == k) { ops[b].noEol = true; break }
                                if (ops[b].kind == ' ') break
                            }
                        }
                        i++; continue
                    }
                    if (line.startsWith(" ") && oldRem > 0 && newRem > 0) { ops.add(Op(' ', line.substring(1))); oldRem--; newRem--; last = ' '; i++; continue }
                    if (line.startsWith("-") && oldRem > 0) { ops.add(Op('-', line.substring(1))); oldRem--; last = '-'; i++; continue }
                    if (line.startsWith("+") && newRem > 0) { ops.add(Op('+', line.substring(1))); newRem--; last = '+'; i++; continue }
                    if (line.isEmpty() && oldRem > 0 && newRem > 0) { ops.add(Op(' ', "")); oldRem--; newRem--; last = ' '; i++; continue }
                    return Parsed.Bad(Messages.text("patchMalformedHunkLine", "line" to line))
                }
                if (oldRem != 0 || newRem != 0) return Parsed.Bad(Messages.text("patchTruncatedUnifiedDiffHunk"))
                hunks.add(Hunk.Numbered(oldStart, oldCount, newStart, newCount, ops))
                while (i < lines.size && PREAMBLE.containsMatchIn(lines[i])) i++
                continue
            }
            val ctx = CONTEXT.matchEntire(header)
            if (ctx != null) {
                val anchor = ctx.groupValues[1].takeIf { it.isNotEmpty() }
                val ops = ArrayList<Op>()
                var eof = false
                i++
                while (i < lines.size) {
                    val line = lines[i]
                    if (NUMBERED.matches(line) || CONTEXT.matches(line) || PREAMBLE.containsMatchIn(line)) break
                    if (line == "*** End of File") { eof = true; i++; break }
                    if (line.startsWith("\\")) { if (ops.isNotEmpty()) ops.last().noEol = true; i++; continue }
                    when {
                        line.startsWith(" ") -> ops.add(Op(' ', line.substring(1)))
                        line.startsWith("-") -> ops.add(Op('-', line.substring(1)))
                        line.startsWith("+") -> ops.add(Op('+', line.substring(1)))
                        else -> return Parsed.Bad(Messages.text("patchMalformedChunkLine", "line" to line))
                    }
                    i++
                }
                hunks.add(Hunk.Context(anchor, eof, ops))
                while (i < lines.size && PREAMBLE.containsMatchIn(lines[i])) i++
                continue
            }
            return Parsed.Bad(Messages.text("patchUnexpectedDiffLine", "header" to header))
        }
        return if (hunks.isEmpty()) Parsed.Bad(Messages.text("patchNoHunksInDiff")) else Parsed.Ok(hunks)
    }

    private fun invert(h: Hunk): Hunk {
        val ops = h.ops.map { Op(if (it.kind == '-') '+' else if (it.kind == '+') '-' else ' ', it.text, it.noEol) }
        return when (h) {
            is Hunk.Numbered -> Hunk.Numbered(h.newStart, h.newCount, h.oldStart, h.oldCount, ops)
            is Hunk.Context -> Hunk.Context(h.changeContext, h.isEndOfFile, ops)
        }
    }

    private fun find(hay: List<String>, needle: List<String>, from: Int, atEnd: Boolean): Int {
        if (needle.isEmpty()) return if (atEnd) hay.size else from
        if (atEnd) {
            val start = hay.size - needle.size
            if (start < from) return -1
            for (o in needle.indices) if (hay[start + o] != needle[o]) return -1
            return start
        }
        var start = from
        while (start + needle.size <= hay.size) {
            var ok = true
            for (o in needle.indices) if (hay[start + o] != needle[o]) { ok = false; break }
            if (ok) return start
            start++
        }
        return -1
    }

    private fun applyHunks(baseText: String, hunks: List<Hunk>, unique: Boolean): PatchOutcome {
        val base = split(baseText)
        val out = ArrayList<String>()
        var cursor = 0
        var trailing = if (base.lines.isEmpty()) true else base.trailingNewline
        for (h in hunks) {
            val target: Int
            when (h) {
                is Hunk.Numbered -> {
                    target = if (h.oldCount == 0) h.oldStart else h.oldStart - 1
                    if (target < cursor || target + h.oldCount > base.lines.size) return PatchOutcome.Failed(Messages.text("patchHunkRangeDoesNotFitFile"))
                }
                is Hunk.Context -> {
                    val oldLines = h.ops.filter { it.kind != '+' }.map { it.text }
                    var searchStart = cursor
                    if (h.changeContext != null) {
                        val at = base.lines.subList(cursor, base.lines.size).indexOf(h.changeContext).let { if (it < 0) -1 else it + cursor }
                        if (at < 0) return PatchOutcome.Failed(Messages.text("patchContextAnchorNotFound", "anchor" to h.changeContext.toString()))
                        if (unique && oldLines.isEmpty() && !h.isEndOfFile && base.lines.subList(at + 1, base.lines.size).contains(h.changeContext)) {
                            return PatchOutcome.Failed(Messages.text("patchAmbiguousContextHunkInReverse"))
                        }
                        searchStart = if (h.ops.isNotEmpty() && h.ops[0].text == h.changeContext) at else at + 1
                    }
                    if (oldLines.isEmpty() && h.changeContext == null && !h.isEndOfFile && base.lines.isNotEmpty()) {
                        return PatchOutcome.Failed(Messages.text("patchAmbiguousUnanchoredInsertionChunk"))
                    }
                    target = find(base.lines, oldLines, searchStart, h.isEndOfFile && oldLines.isNotEmpty())
                    if (target < 0) return PatchOutcome.Failed(Messages.text("patchChunkLinesDoNotMatchFile"))
                    if (unique && !h.isEndOfFile && oldLines.isNotEmpty() && find(base.lines, oldLines, target + 1, false) >= 0) {
                        return PatchOutcome.Failed(Messages.text("patchAmbiguousContextHunkInReverse"))
                    }
                }
            }
            for (k in cursor until target) out.add(base.lines[k])
            var pos = target
            var lastOld: Op? = null
            var lastNew: Op? = null
            for (op in h.ops) {
                when (op.kind) {
                    ' ' -> {
                        if (pos >= base.lines.size || base.lines[pos] != op.text) return PatchOutcome.Failed(Messages.text("patchContextLineMismatch"))
                        out.add(op.text); pos++; lastOld = op; lastNew = op
                    }
                    '-' -> {
                        if (pos >= base.lines.size || base.lines[pos] != op.text) return PatchOutcome.Failed(Messages.text("patchRemovedLineMismatch"))
                        pos++; lastOld = op
                    }
                    else -> { out.add(op.text); lastNew = op }
                }
            }
            if (pos == base.lines.size) {
                if (lastOld?.noEol == true && base.trailingNewline) return PatchOutcome.Failed(Messages.text("patchEndOfFileNewlineMismatch"))
                if (lastNew != null) {
                    trailing = if (lastNew.noEol) false else if (lastNew.kind == '+') true else base.trailingNewline
                }
            }
            cursor = pos
        }
        for (k in cursor until base.lines.size) out.add(base.lines[k])
        if (out.isEmpty()) return PatchOutcome.Ok("")
        return PatchOutcome.Ok(join(out, base.eol, trailing))
    }

    fun apply(baseText: String, diff: String): PatchOutcome =
        when (val p = parse(diff)) {
            is Parsed.Bad -> PatchOutcome.Failed(p.reason)
            is Parsed.Ok -> applyHunks(baseText, p.hunks, false)
        }

    fun applyReverse(afterText: String, diff: String): PatchOutcome =
        when (val p = parse(diff)) {
            is Parsed.Bad -> PatchOutcome.Failed(p.reason)
            is Parsed.Ok -> applyHunks(afterText, p.hunks.map(::invert), true)
        }

    /** The proposed text of one change from the file on disk (null when absent). */
    fun applyForward(disk: String?, change: FileUpdateChange): PatchOutcome =
        when (change.kind) {
            PatchKind.Add -> if (singleSide(change.diff, '+')) apply("", change.diff) else PatchOutcome.Ok(change.diff)
            PatchKind.Delete -> when {
                disk == null -> PatchOutcome.Failed(Messages.text("patchFileToDeleteMissing"))
                change.diff.isEmpty() -> PatchOutcome.Ok("")
                singleSide(change.diff, '-') -> apply(disk, change.diff)
                disk == change.diff -> PatchOutcome.Ok("")
                else -> PatchOutcome.Failed(Messages.text("patchFileContentDiffersFromDeletedText"))
            }
            is PatchKind.Update -> {
                if (disk == null) PatchOutcome.Failed(Messages.text("patchFileToUpdateMissing"))
                else {
                    val stripped = stripMoveFooter(change.diff, moveTargetOf(change.kind))
                    if (stripped.isBlank()) PatchOutcome.Ok(disk) else apply(disk, stripped)
                }
            }
        }

    /** The text before an applied change, from the file as it is now (null when absent). */
    fun applyReverse(disk: String?, change: FileUpdateChange): PatchOutcome =
        when (change.kind) {
            PatchKind.Add -> {
                val expected = applyForward(null, change)
                when {
                    expected is PatchOutcome.Failed -> expected
                    disk == null || disk != (expected as PatchOutcome.Ok).content -> PatchOutcome.Failed(Messages.text("patchAddedFileModified"))
                    else -> PatchOutcome.Ok("")
                }
            }
            PatchKind.Delete -> when {
                disk != null -> PatchOutcome.Failed(Messages.text("patchDeletedFileRecreated"))
                singleSide(change.diff, '-') -> applyReverse("", change.diff)
                else -> PatchOutcome.Ok(change.diff)
            }
            is PatchKind.Update -> {
                if (disk == null) PatchOutcome.Failed(Messages.text("patchUpdatedFileMissing"))
                else {
                    val stripped = stripMoveFooter(change.diff, moveTargetOf(change.kind))
                    if (stripped.isBlank()) PatchOutcome.Ok(disk) else applyReverse(disk, stripped)
                }
            }
        }
}
