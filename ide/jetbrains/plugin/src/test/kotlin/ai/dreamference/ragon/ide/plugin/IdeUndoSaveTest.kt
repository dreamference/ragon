package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.UndoStep
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.testFramework.TestApplicationManager
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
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
            val created = directory.resolve("created.txt").apply { writeText("edited\n") }
            val removed = directory.resolve("removed.txt")
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                app.invokeAndWait {
                    val outcomes = IdeUndoApplier(project).apply(listOf(
                        UndoStep(changed.name, changed.path, changed.path, changed.canonicalPath, changed.canonicalPath, "before  \n", "after\n"),
                        UndoStep(removed.name, removed.path, removed.path, removed.canonicalPath, removed.canonicalPath, "restored\n", null),
                        UndoStep(created.name, created.path, created.path, created.canonicalPath, created.canonicalPath, "initial\n", "edited\n"),
                        UndoStep(created.name, created.path, created.path, created.canonicalPath, created.canonicalPath, null, "initial\n"),
                    ))

                    assertEquals(4, outcomes.size)
                    assertTrue(outcomes.all { it.done }, outcomes.toString())
                    assertEquals("before  \n", changed.readText())
                    assertFalse(created.exists())
                    assertEquals("restored\n", removed.readText())
                }
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
