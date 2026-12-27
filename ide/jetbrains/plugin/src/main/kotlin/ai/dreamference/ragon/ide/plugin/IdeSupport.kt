package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.BufferState
import ai.dreamference.ragon.ide.Messages as M
import ai.dreamference.ragon.ide.UndoApplier
import ai.dreamference.ragon.ide.UndoOutcome
import ai.dreamference.ragon.ide.UndoStep
import com.intellij.diff.DiffContentFactory
import com.intellij.diff.DiffManager
import com.intellij.diff.requests.SimpleDiffRequest
import com.intellij.diff.util.DiffUserDataKeys
import com.intellij.openapi.actionSystem.ActionUpdateThread
import com.intellij.openapi.actionSystem.AnAction
import com.intellij.openapi.actionSystem.AnActionEvent
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.command.WriteCommandAction
import com.intellij.openapi.editor.Document
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileTypes.FileTypeManager
import com.intellij.openapi.project.Project
import com.intellij.openapi.vfs.LocalFileSystem
import com.intellij.openapi.vfs.newvfs.ManagingFS
import java.io.File
import com.intellij.icons.AllIcons
import com.intellij.openapi.actionSystem.ex.ActionUtil
import javax.swing.Icon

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

    /** Checks one step before it writes, allowing unsaved text this command has already restored. */
    private fun preflight(lfs: LocalFileSystem, s: UndoStep, restored: Set<Document>): String? {
        val current = lfs.refreshAndFindFileByPath(s.currentPath)
        if (s.current == null) {
            if (current != null) return M.text("undoAppeared")
        } else {
            if (current == null) return M.text("undoGone")
            val doc = FileDocumentManager.getInstance().getDocument(current) ?: return M.text("undoUnreadable")
            if (norm(doc.text) != norm(s.current)) return M.text("undoChanged")
            if (doc !in restored && FileDocumentManager.getInstance().isDocumentUnsaved(doc)) return M.text("undoUnsavedEdits")
        }
        // On a disk that ignores case, the old name of a case-only rename finds the current file itself.
        val occupant = if (s.currentPath != s.beforePath) lfs.refreshAndFindFileByPath(s.beforePath) else null
        if (occupant != null && occupant != current) return M.text("undoNameTaken")
        return null
    }

    override fun apply(steps: List<UndoStep>): List<UndoOutcome> {
        val outcomes = ArrayList<UndoOutcome>()
        val restored = LinkedHashMap<Int, Document>()
        WriteCommandAction.runWriteCommandAction(project, M.text("undoCommand"), "ragon.undo", Runnable {
            val lfs = LocalFileSystem.getInstance()
            val restoredDocuments = HashSet<Document>()
            for (s in steps) {
                try {
                    val root = project.basePath ?: error(M.text("undoOutsideProject"))
                    for ((path, diskPath) in listOf(s.currentPath to s.currentDiskPath, s.beforePath to s.beforeDiskPath)) {
                        val resolved = ai.dreamference.ragon.ide.WorkspaceFiles.resolve(path, listOf(root)) ?: error(M.text("undoOutsideProject"))
                        if (ai.dreamference.ragon.ide.WorkspaceFiles.hasSymlinkSegment(root, resolved.fsPath)) error(M.text("undoSymbolicLink"))
                        if (resolved.diskPath != diskPath) error(M.text("undoChanged"))
                    }
                    val refusal = preflight(lfs, s, restoredDocuments)
                    if (refusal != null) { outcomes.add(UndoOutcome(s.displayPath, false, refusal)); continue }
                    val current = lfs.refreshAndFindFileByPath(s.currentPath)
                    val before = s.before
                    if (before == null) {
                        (current ?: error(M.text("undoGone"))).delete(this)
                        outcomes.add(UndoOutcome(s.displayPath, true))
                        continue
                    }
                    val target = File(s.beforePath)
                    val directory = lfs.refreshAndFindFileByPath(target.parent) ?: error(M.text("undoFolderGone"))
                    val oldParent = current?.parent
                    val oldName = current?.name
                    var created: com.intellij.openapi.vfs.VirtualFile? = null
                    var originalDoc: Document? = null
                    var originalText: String? = null
                    val outcome = ai.dreamference.ragon.ide.restoreUndoText(s.displayPath, before, document = {
                        // createChildData can return an existing child. The check and creation share this write action.
                        if (current == null && directory.findChild(target.name) != null) error(M.text("undoAppeared"))
                        val file = current ?: directory.createChildData(this, target.name).also { created = it }
                        val doc = FileDocumentManager.getInstance().getDocument(file)
                        if (doc == null || !doc.isWritable || !file.isWritable) null else {
                            originalDoc = doc
                            originalText = doc.text
                            { text: String -> doc.setText(text.replace("\r\n", "\n")) }
                        }
                    }, relocate = {
                        if (current != null && s.currentPath != s.beforePath) {
                            val child = directory.findChild(target.name)
                            if (child != null && child != current) error(M.text("undoNameTaken"))
                            if (current.parent != directory) current.move(this, directory)
                            if (current.name != target.name) current.rename(this, target.name)
                        }
                    }, rollback = {
                        if (created != null) {
                            created!!.delete(this)
                        } else if (current != null) {
                            if (current.parent != oldParent) current.move(this, requireNotNull(oldParent))
                            if (current.name != oldName) current.rename(this, requireNotNull(oldName))
                            val doc = originalDoc
                            if (doc != null && doc.text != originalText) doc.setText(requireNotNull(originalText))
                        }
                    })
                    outcomes.add(outcome)
                    if (outcome.done) originalDoc?.let {
                        restoredDocuments.add(it)
                        restored[outcomes.lastIndex] = it
                    }
                } catch (e: Exception) {
                    outcomes.add(UndoOutcome(s.displayPath, false, e.message ?: M.text("undoNotRestored")))
                }
            }
        })
        val documents = FileDocumentManager.getInstance()
        for ((index, doc) in restored) {
            val saved = try {
                documents.saveDocumentAsIs(doc)
                !documents.isDocumentUnsaved(doc)
            } catch (_: Exception) {
                false
            }
            if (!saved) outcomes[index] = outcomes[index].copy(done = false, reason = M.text("undoNotRestored"), partial = true)
        }
        // Newer IDEs may defer VFS writes. Older IDEs write synchronously and lack this method.
        if (restored.isNotEmpty()) {
            try {
                ManagingFS::class.java.getMethod("flushPendingUpdates").invoke(ManagingFS.getInstance())
            } catch (_: NoSuchMethodException) {
                // Older IDE.
            } catch (_: ReflectiveOperationException) {
                for (index in restored.keys) {
                    outcomes[index] = outcomes[index].copy(done = false, reason = M.text("undoNotRestored"), partial = true)
                }
            }
        }
        // The command itself never ran (no outcome at all): every step is reported as not done.
        return if (outcomes.size == steps.size) outcomes else steps.map { UndoOutcome(it.displayPath, false, M.text("undoNotApplied")) }
    }
}

/**
 * Opens an item's change in the IDE's diff viewer. Whatever could not be rebuilt as two texts opens as its
 * raw patch. Decline sits in the toolbar while the item waits and every file was rebuilt, Accept only when this
 * window shows the whole request; otherwise the title points to the card. Both are bound to the request and
 * change revision the view showed (a later request or patch loses).
 */
object DiffOpener {
    fun open(
        project: Project,
        coordinator: ApprovalCoordinator,
        threadId: String,
        turnId: String,
        itemId: String,
        isCurrent: () -> Boolean,
        accept: (String, ApprovalCoordinator.Preview) -> Unit,
    ): Boolean {
        val preview = coordinator.preview(threadId, turnId, itemId) ?: return false
        val view = preview.view
        val factory = DiffContentFactory.getInstance()
        val files = (view as? ApprovalCoordinator.DiffView.Files)?.files ?: emptyList()
        val raw = coordinator.rawPatches(view)
        val waiting = preview.pending != null
        val acceptOffered = preview.acceptOffered
        for (f in files) {
            val type = FileTypeManager.getInstance().getFileTypeByFileName(f.displayPath)
            val request = SimpleDiffRequest(
                preview.title(f),
                factory.create(project, f.left, type),
                factory.create(project, f.right, type),
                M.text(if (waiting) "diffNow" else "diffBefore"),
                M.text(if (waiting) "diffProposed" else "diffNow"),
            )
            if (waiting && raw.isEmpty()) {
                // Without an icon the toolbar draws a blank placeholder: each has one, and its word beside it.
                fun approvalAction(label: String, icon: Icon, decision: String, offered: () -> Boolean) = object : AnAction(label, null, icon) {
                    override fun getActionUpdateThread() = ActionUpdateThread.BGT
                    override fun update(e: AnActionEvent) {
                        e.presentation.putClientProperty(ActionUtil.SHOW_TEXT_IN_TOOLBAR, true)
                        e.presentation.isVisible = isCurrent()
                        e.presentation.isEnabled = isCurrent() && offered()
                    }
                    override fun actionPerformed(e: AnActionEvent) {
                        if (isCurrent() && offered()) accept(decision, preview)
                    }
                }
                request.putUserData(
                    DiffUserDataKeys.CONTEXT_ACTIONS,
                    listOfNotNull(
                        if (acceptOffered) approvalAction(M.text("accept"), AllIcons.Actions.Checked, "accept") { preview.acceptOffered } else null,
                        approvalAction(M.text("decline"), AllIcons.Actions.Cancel, "decline") { preview.waits },
                    ),
                )
            }
            DiffManager.getInstance().showDiff(project, request)
        }
        val text = FileTypeManager.getInstance().getFileTypeByFileName("patch.txt")
        for ((path, patch) in raw) {
            DiffManager.getInstance().showDiff(
                project,
                SimpleDiffRequest(preview.title(path), factory.create(project, "", text), factory.create(project, patch, text), "", M.text("rawPatch")),
            )
        }
        return files.isNotEmpty() || raw.isNotEmpty()
    }
}
