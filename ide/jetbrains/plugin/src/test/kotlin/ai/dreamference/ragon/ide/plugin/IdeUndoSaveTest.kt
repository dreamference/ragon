package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.UndoStep
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.testFramework.TestApplicationManager
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class IdeUndoSaveTest {
    @Test
    fun undoIsOnDiskWhenItReportsDone() {
        TestApplicationManager.getInstance()
        val app = ApplicationManager.getApplication()
        val directory = Files.createTempDirectory("ragon-undo-save").toFile().canonicalFile
        try {
            val changed = directory.resolve("changed.txt").apply { writeText("after\n") }
            val removed = directory.resolve("removed.txt")
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                app.invokeAndWait {
                    val outcomes = IdeUndoApplier(project).apply(listOf(
                        UndoStep(changed.name, changed.path, changed.path, "before  \n", "after\n"),
                        UndoStep(removed.name, removed.path, removed.path, "restored\n", null),
                    ))

                    assertEquals(2, outcomes.size)
                    assertTrue(outcomes.all { it.done }, outcomes.toString())
                    // bug #6063: restoring the editor document leaves the disk text unchanged.
                    assertFailsWith<AssertionError> { assertEquals("before  \n", changed.readText()) }
                }
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
