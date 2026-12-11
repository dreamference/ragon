package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.BufferState
import ai.dreamference.ragon.ide.UndoApplier
import ai.dreamference.ragon.ide.UndoOutcome
import ai.dreamference.ragon.ide.UndoStep
import com.intellij.diff.DiffContentFactory
import com.intellij.diff.DiffManager
import com.intellij.diff.requests.SimpleDiffRequest
import com.intellij.diff.util.DiffUserDataKeys
import com.intellij.openapi.actionSystem.AnAction
import com.intellij.openapi.actionSystem.AnActionEvent
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.command.WriteCommandAction
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileTypes.FileTypeManager
import com.intellij.openapi.project.Project
import com.intellij.openapi.vfs.LocalFileSystem
import java.io.File

/** Unsaved edits, as the editor's document manager knows them. */
object IdeBuffers : BufferState {
    override fun isDirty(fsPath: String): Boolean {
        val result = booleanArrayOf(false)
        ApplicationManager.getApplication().runReadAction {
            val file = LocalFileSystem.getInstance().findFileByPath(fsPath) ?: return@runReadAction
            val doc = FileDocumentManager.getInstance().getCachedDocument(file) ?: return@runReadAction
            result[0] = FileDocumentManager.getInstance().isDocumentUnsaved(doc)
        }
        return result[0]
    }
}

/**
 * Undo of a turn as ONE write command in the editor's own undo history ("Undo turn's changes"), so
 * Edit > Undo reverts it. Files are changed through the document and virtual-file layers, never with
 * raw I/O, so the editor's copy and the disk stay one.
 */
class IdeUndoApplier(private val project: Project) : UndoApplier {
    private fun norm(t: String?) = t?.replace("\r\n", "\n")

    /** Checks one step against the editor's current state BEFORE anything is written; the refusal reason, or null. */
    private fun preflight(lfs: LocalFileSystem, s: UndoStep): String? {
        val current = lfs.refreshAndFindFileByPath(s.currentPath)
        if (s.current == null) {
            if (current != null) return "the file appeared since"
        } else {
            if (current == null) return "the file is gone"
            val doc = FileDocumentManager.getInstance().getDocument(current) ?: return "cannot read the file"
            if (norm(doc.text) != norm(s.current)) return "the file changed since"
            if (FileDocumentManager.getInstance().isDocumentUnsaved(doc)) return "has unsaved edits"
        }
        if (s.currentPath != s.beforePath && lfs.refreshAndFindFileByPath(s.beforePath) != null) return "the original name is taken"
        return null
    }

    override fun apply(steps: List<UndoStep>): List<UndoOutcome> {
        val outcomes = ArrayList<UndoOutcome>()
        WriteCommandAction.runWriteCommandAction(project, "Undo Ragon turn's changes", "ragon.undo", Runnable {
            val lfs = LocalFileSystem.getInstance()
            for (s in steps) {
                val refusal = preflight(lfs, s)
                if (refusal != null) { outcomes.add(UndoOutcome(s.displayPath, false, refusal)); continue }
                try {
                    val before = s.before
                    val current = lfs.refreshAndFindFileByPath(s.currentPath)
                    when {
                        before == null -> current?.delete(this)
                        current == null -> {
                            val parent = File(s.beforePath).parentFile
                            parent.mkdirs()
                            val dir = lfs.refreshAndFindFileByPath(parent.path) ?: error("no folder for ${s.displayPath}")
                            val created = dir.createChildData(this, File(s.beforePath).name)
                            FileDocumentManager.getInstance().getDocument(created)?.setText(before)
                        }
                        else -> {
                            // Move first: when the move fails nothing was edited.
                            if (s.currentPath != s.beforePath) {
                                val target = File(s.beforePath)
                                val dir = lfs.refreshAndFindFileByPath(target.parent) ?: error("no folder for ${s.displayPath}")
                                if (current.parent != dir) current.move(this, dir)
                                if (current.name != target.name) current.rename(this, target.name)
                            }
                            FileDocumentManager.getInstance().getDocument(current)?.setText(before)
                        }
                    }
                    outcomes.add(UndoOutcome(s.displayPath, true))
                } catch (e: Exception) {
                    outcomes.add(UndoOutcome(s.displayPath, false, "could not be written"))
                }
            }
        })
        // The command itself never ran (no outcome at all): every step is reported as not done.
        return if (outcomes.size == steps.size) outcomes else steps.map { UndoOutcome(it.displayPath, false, "not applied") }
    }
}

/**
 * Opens an item's change in the IDE's diff viewer. Whatever could not be rebuilt as two texts opens as its
 * raw patch. Accept and Decline sit in the toolbar only while the item waits AND every file was rebuilt, and
 * they are bound to the request and change revision the view showed (a later request or patch loses).
 */
object DiffOpener {
    fun open(project: Project, coordinator: ApprovalCoordinator, threadId: String, itemId: String, accept: (String, Any, Int) -> Unit): Boolean {
        val view = coordinator.diffView(threadId, itemId) ?: return false
        val factory = DiffContentFactory.getInstance()
        val pending = coordinator.pendingFor(threadId, itemId)
        val revision = coordinator.revisionOf(threadId, itemId)
        val files = (view as? ApprovalCoordinator.DiffView.Files)?.files ?: emptyList()
        val raw = coordinator.rawPatches(view)
        val waiting = pending != null && revision != null && raw.isEmpty()
        for (f in files) {
            val type = FileTypeManager.getInstance().getFileTypeByFileName(f.displayPath)
            val request = SimpleDiffRequest(
                f.displayPath,
                factory.create(project, f.left, type),
                factory.create(project, f.right, type),
                if (waiting) "Now" else "Before",
                if (waiting) "Proposed" else "Now",
            )
            if (waiting) {
                val rid = pending!!.requestId
                val rev = revision!!
                request.putUserData(
                    DiffUserDataKeys.CONTEXT_ACTIONS,
                    listOf(
                        object : AnAction("Accept") { override fun actionPerformed(e: AnActionEvent) = accept("accept", rid, rev) },
                        object : AnAction("Decline") { override fun actionPerformed(e: AnActionEvent) = accept("decline", rid, rev) },
                    ),
                )
            }
            DiffManager.getInstance().showDiff(project, request)
        }
        val text = FileTypeManager.getInstance().getFileTypeByFileName("patch.txt")
        for ((path, patch) in raw) {
            DiffManager.getInstance().showDiff(
                project,
                SimpleDiffRequest("$path (raw patch)", factory.create(project, "", text), factory.create(project, patch, text), "", "Patch"),
            )
        }
        return files.isNotEmpty() || raw.isNotEmpty()
    }
}
