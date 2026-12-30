package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Messages
import ai.dreamference.ragon.ide.UndoStep
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.openapi.vfs.LocalFileSystem
import com.intellij.testFramework.TestApplicationManager
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class IdeUndoApplierTest {
    @Test
    fun undo_restores_two_steps_in_one_document() {
        TestApplicationManager.getInstance()
        val app = ApplicationManager.getApplication()
        val directory = Files.createTempDirectory("ragon-undo").toFile().canonicalFile
        try {
            val clean = directory.resolve("clean.txt").apply { writeText("last\n") }
            val dirty = directory.resolve("dirty.txt").apply { writeText("disk\n") }
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                app.invokeAndWait {
                    val files = LocalFileSystem.getInstance()
                    val documents = FileDocumentManager.getInstance()
                    val cleanDocument = assertNotNull(documents.getDocument(assertNotNull(files.refreshAndFindFileByPath(clean.path))))
                    val dirtyDocument = assertNotNull(documents.getDocument(assertNotNull(files.refreshAndFindFileByPath(dirty.path))))
                    app.runWriteAction { dirtyDocument.setText("unsaved\n") }
                    assertTrue(documents.isDocumentUnsaved(dirtyDocument))

                    val outcomes = IdeUndoApplier(project).apply(listOf(
                        UndoStep(clean.name, clean.path, clean.path, "middle\n", "last\n"),
                        UndoStep(dirty.name, dirty.path, dirty.path, "older\n", "unsaved\n"),
                        UndoStep(clean.name, clean.path, clean.path, "first\n", "middle\n"),
                    ))

                    assertTrue(outcomes[0].done)
                    assertEquals(Messages.text("undoUnsavedEdits"), outcomes[1].reason)
                    assertEquals("unsaved\n", dirtyDocument.text)
                    // bug #5896: the final reverse step mistakes the first step's write for a user's edit.
                    assertFailsWith<AssertionError> { assertTrue(outcomes[2].done) }
                    assertEquals(Messages.text("undoUnsavedEdits"), outcomes[2].reason)
                    assertEquals("middle\n", cleanDocument.text)
                }
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
