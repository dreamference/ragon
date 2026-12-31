package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCoordinator
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.testFramework.TestApplicationManager
import org.testng.SkipException
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.fail

/** The real project service over a child that plays `ragon ide-bridge --stdio` in a few lines of shell. */
class ProjectServiceRequestTest {
    private val bridge = """
        #!/usr/bin/env bash
        printf '%s\n' '{"__ragonIdeFeatures":{"jetbrains_plugin":true}}'
        reviews=0
        while IFS= read -r line; do
            id=${'$'}(printf '%s' "${'$'}line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
            case "${'$'}line" in
                *'"method":"initialize"'*) printf '{"id":"%s","result":{}}\n' "${'$'}id" ;;
                *'"method":"thread/start"'*) printf '{"id":"%s","result":{"thread":{"id":"thread-1"}}}\n' "${'$'}id" ;;
                *'"method":"turn/start"'*)
                    printf '{"id":"%s","result":{}}\n' "${'$'}id"
                    printf '%s\n' '{"method":"item/agentMessage/delta","params":{"threadId":"sub-1","turnId":"u","itemId":"m","delta":"x"}}' ;;
                *'"method":"review/start"'*)
                    if [[ "${'$'}line" != *'"threadId":"thread-1"'* ]]; then
                        printf '{"id":"%s","error":{"code":-32000,"message":"review used the wrong thread"}}\n' "${'$'}id"
                        continue
                    fi
                    reviews=${'$'}((reviews + 1))
                    if [ "${'$'}reviews" = 1 ]; then printf '{"id":"%s","error":{"code":-32000,"message":"review refused by the server"}}\n' "${'$'}id"
                    else printf '{"id":"%s","__ragonFailed":"review refused by the policy"}\n' "${'$'}id"; fi ;;
            esac
        done
    """.trimIndent() + "\n"

    private fun await(what: String, seconds: Int = 20, done: () -> Boolean) {
        val end = System.nanoTime() + seconds * 1_000_000_000L
        while (!done()) {
            if (System.nanoTime() > end) fail("timed out waiting for $what")
            Thread.sleep(20)
        }
    }

    @Test
    fun aReviewThatDoesNotStartIsSaidInThePanel() = withService { _, approvals, log ->
        // The stand-in answers the first review with an error, the second with the bridge's refusal line.
        for (why in listOf("review refused by the server", "review refused by the policy")) {
            approvals.reviewChanges("thread-1")
            await(why, 10) { log.any { why in it } }
        }
    }

    @Test
    fun theWindowsThreadIsActedOnNotTheLastOneHeard() = withService { service, approvals, log ->
        assertEquals(null, service.submit("hello", null))
        await("the sub-agent's message") { approvals.lastThread == "sub-1" }
        assertEquals("thread-1", approvals.reviewableThread())
        assertEquals(true, approvals.reviewChanges())
        await("review sent to the window thread") { log.any { "review refused by the server" in it } }
    }

    private fun withService(test: (RagonProjectService, ApprovalCoordinator, List<String>) -> Unit) {
        if (System.getProperty("os.name").startsWith("Windows")) throw SkipException("the stand-in bridge is a shell script")
        TestApplicationManager.getInstance()
        val app = ApplicationManager.getApplication()
        val directory = Files.createTempDirectory("ragon-service").toFile().canonicalFile
        val settings = RagonSettings.getInstance()
        val before = settings.executable
        try {
            val script = directory.resolve("ragon").apply { writeText(bridge); setExecutable(true) }
            settings.executable = script.path
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                val service = project.getService(RagonProjectService::class.java)
                val log = CopyOnWriteArrayList<String>()
                service.addObserver(object : RagonProjectService.Observer {
                    override fun stateChanged(state: ai.dreamference.ragon.ide.RagonState) {}
                    override fun logText(text: String) { log.add(text) }
                })
                service.ensureStarted()
                await("the ready bridge", 60) { service.approvals != null }
                test(service, assertNotNull(service.approvals), log)
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            settings.executable = before
            directory.deleteRecursively()
        }
    }
}
