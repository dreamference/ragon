package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Messages as M
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.BufferState
import ai.dreamference.ragon.ide.UndoApplier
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
    override fun apply(steps: List<UndoStep>): Boolean {
        var ok = true
        WriteCommandAction.runWriteCommandAction(project, M.text("undoCommand"), "ragon.undo", Runnable {
            val lfs = LocalFileSystem.getInstance()
            for (s in steps) {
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
                            FileDocumentManager.getInstance().getDocument(current)?.setText(before)
                            if (s.currentPath != s.beforePath) {
                                val target = File(s.beforePath)
                                val dir = lfs.refreshAndFindFileByPath(target.parent) ?: error("no folder for ${s.displayPath}")
                                if (current.parent != dir) current.move(this, dir)
                                if (current.name != target.name) current.rename(this, target.name)
                            }
                        }
                    }
                } catch (e: Exception) {
                    ok = false
                }
            }
        })
        return ok
    }
}

/** Opens an item's change in the IDE's diff viewer, with Accept and Decline in its toolbar while the item waits. */
object DiffOpener {
    fun open(project: Project, coordinator: ApprovalCoordinator, threadId: String, itemId: String, accept: (String) -> Unit): Boolean {
        val view = coordinator.diffView(threadId, itemId) ?: return false
        val files = (view as? ApprovalCoordinator.DiffView.Files)?.files ?: return false
        val factory = DiffContentFactory.getInstance()
        val waiting = coordinator.pendingFor(threadId, itemId) != null
        for (f in files) {
            val type = FileTypeManager.getInstance().getFileTypeByFileName(f.displayPath)
            val request = SimpleDiffRequest(
                f.displayPath,
                factory.create(project, f.left, type),
                factory.create(project, f.right, type),
                M.text(if (waiting) "diffNow" else "diffBefore"),
                M.text(if (waiting) "diffProposed" else "diffNow"),
            )
            if (waiting) {
                request.putUserData(
                    DiffUserDataKeys.CONTEXT_ACTIONS,
                    listOf(
                        object : AnAction(M.text("accept")) { override fun actionPerformed(e: AnActionEvent) = accept("accept") },
                        object : AnAction(M.text("decline")) { override fun actionPerformed(e: AnActionEvent) = accept("decline") },
                    ),
                )
            }
            DiffManager.getInstance().showDiff(project, request)
        }
        return true
    }
}
