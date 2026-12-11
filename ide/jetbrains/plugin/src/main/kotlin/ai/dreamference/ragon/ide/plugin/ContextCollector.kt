package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ActiveFile
import ai.dreamference.ragon.ide.ContextSources
import ai.dreamference.ragon.ide.DiagnosticLine
import ai.dreamference.ragon.ide.FileDescriptor
import ai.dreamference.ragon.ide.IdeContext
import ai.dreamference.ragon.ide.Position
import ai.dreamference.ragon.ide.Range
import ai.dreamference.ragon.ide.Severity
import com.intellij.codeInsight.daemon.impl.DaemonCodeAnalyzerEx
import com.intellij.codeInsight.daemon.impl.HighlightInfo
import com.intellij.lang.annotation.HighlightSeverity
import com.intellij.openapi.application.ReadAction
import com.intellij.openapi.editor.Document
import com.intellij.openapi.editor.Editor
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.project.Project
import com.intellij.openapi.roots.ProjectFileIndex
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.util.Processor

/**
 * Reads the editor, the open tabs and the problems the IDE already shows, into the data model the
 * core renders (spec §4.1; the counterpart of `ide/vscode/src/context.ts`'s collector). Errors and
 * warnings only, for the active file and for other visible editors that have a selection.
 */
object ContextCollector {
    fun collect(project: Project): IdeContext = ReadAction.compute<IdeContext, RuntimeException> { read(project) }

    private fun relative(project: Project, file: VirtualFile): String {
        val root = ProjectFileIndex.getInstance(project).getContentRootForFile(file)?.path ?: project.basePath
        val path = file.path
        return if (root != null && path.startsWith("$root/")) path.removePrefix("$root/") else path
    }

    private fun position(document: Document, offset: Int): Position {
        val at = offset.coerceIn(0, document.textLength)
        val line = document.getLineNumber(at)
        return Position(line, at - document.getLineStartOffset(line))
    }

    private fun selections(editor: Editor): List<Range> =
        editor.caretModel.allCarets.map { Range(position(editor.document, it.selectionStart), position(editor.document, it.selectionEnd)) }

    private fun hasSelection(editor: Editor) = editor.caretModel.allCarets.any { it.hasSelection() }

    private fun read(project: Project): IdeContext {
        val manager = FileEditorManager.getInstance(project)
        val editor = manager.selectedTextEditor
        val activeFile = editor?.let { e ->
            val file = FileDocumentManager.getInstance().getFile(e.document)
            file?.let {
                val path = relative(project, it)
                val all = selections(e)
                val primary = e.caretModel.primaryCaret
                ActiveFile(
                    FileDescriptor(it.name, path),
                    Range(position(e.document, primary.selectionStart), position(e.document, primary.selectionEnd)),
                    if (primary.hasSelection()) primary.selectedText ?: "" else "",
                    all,
                )
            }
        }
        val tabs = LinkedHashMap<String, FileDescriptor>()
        for (file in manager.openFiles) {
            if (!file.isInLocalFileSystem) continue
            val path = relative(project, file)
            tabs.putIfAbsent(path, FileDescriptor(file.name, path))
        }
        // Visible editors only (the split panes on screen), as the VS Code collector does: a background tab's selection is not shown, so its problems are not read.
        val visible = FileEditorManager.getInstance(project).selectedEditors
            .filterIsInstance<com.intellij.openapi.fileEditor.TextEditor>().map { it.editor }
        val sources = ContextSources.select(editor, visible, ::hasSelection)
        val diagnostics = ArrayList<DiagnosticLine>()
        val done = HashSet<VirtualFile>()
        for (source in sources) {
            val file = FileDocumentManager.getInstance().getFile(source.document) ?: continue
            if (!done.add(file)) continue
            diagnostics += problems(project, source.document, relative(project, file))
        }
        return IdeContext(activeFile, tabs.values.toList(), diagnostics)
    }

    private fun problems(project: Project, document: Document, path: String): List<DiagnosticLine> {
        val found = ArrayList<DiagnosticLine>()
        DaemonCodeAnalyzerEx.processHighlights(document, project, HighlightSeverity.WARNING, 0, document.textLength, Processor<HighlightInfo> { info ->
            val severity = when {
                info.severity >= HighlightSeverity.ERROR -> Severity.ERROR
                info.severity >= HighlightSeverity.WARNING -> Severity.WARNING
                else -> null
            }
            val message = info.description
            if (severity != null && message != null) {
                val at = position(document, info.startOffset)
                found += DiagnosticLine(path, at.line, at.character, severity, info.inspectionToolId ?: "", message)
            }
            true
        })
        return found
    }
}
