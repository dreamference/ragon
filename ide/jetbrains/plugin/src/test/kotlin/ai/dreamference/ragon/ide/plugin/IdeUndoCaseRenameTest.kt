package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalHost
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.testFramework.TestApplicationManager
import org.testng.SkipException
import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull

class IdeUndoCaseRenameTest {
    @Test
    fun undoRenamesBackAFileWhoseNameChangedOnlyInCase() {
        val directory = Files.createTempDirectory("ragon-undo-case").toRealPath().toFile()
        try {
            val renamed = directory.resolve("README.md").apply { writeText("after\n") }
            if (!directory.resolve("readme.md").exists()) throw SkipException("this disk tells upper and lower case apart")
            TestApplicationManager.getInstance()
            val app = ApplicationManager.getApplication()
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                val host = object : ApprovalHost {
                    override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>) = true
                    override fun requestServer(method: String, params: Map<String, Any?>) {}
                    override fun notify(event: ApprovalEvent) {}
                }
                val approvals = ApprovalCoordinator(host, IdeBuffers, { listOf(directory.path) })
                approvals.handleServerMessage(mapOf("method" to "thread/started",
                    "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to directory.path))))
                approvals.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1",
                    "item" to mapOf("type" to "fileChange", "id" to "m1", "status" to "completed", "changes" to listOf(mapOf(
                        "path" to "readme.md", "kind" to mapOf("type" to "update", "move_path" to "README.md"),
                        "diff" to "@@ -1 +1 @@\n-before\n+after\n"))))))
                app.invokeAndWait {
                    val result = assertNotNull(approvals.undoTurn(IdeUndoApplier(project), "th"))
                    assertFailsWith<AssertionError> {   // bug #6067
                        assertEquals(emptyList(), result.skipped)
                        assertEquals(listOf("readme.md"), directory.list()?.filter { it.equals(renamed.name, ignoreCase = true) })
                        assertEquals("before\n", directory.resolve("readme.md").readText())
                    }
                }
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            directory.deleteRecursively()
        }
    }
}
