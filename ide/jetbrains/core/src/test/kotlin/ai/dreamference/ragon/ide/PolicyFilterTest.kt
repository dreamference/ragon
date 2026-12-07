package ai.dreamference.ragon.ide

import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PolicyFilterTest {
    private val prompts = PlainPrompts()

    @Test fun anAnswerGoesOnlyToARequestTheServerIsWaitingOn() {
        val filter = PolicyFilter()
        val answer = obj("id" to "abc", "result" to obj("decision" to "accept"))
        assertIs<FromPanel.Refuse>(filter.fromPanel(answer, prompts))
        val request = filter.fromServer("""{"id":"abc","method":"item/commandExecution/requestApproval","params":{}}""")
        assertIs<FromServer.Deliver>(request)
        assertEquals(listOf("\"abc\""), filter.pendingRequests())
        assertIs<FromPanel.Send>(filter.fromPanel(answer, prompts))
        assertTrue(filter.pendingRequests().isEmpty())
        // Once answered it takes no second answer.
        assertIs<FromPanel.Refuse>(filter.fromPanel(answer, prompts))
    }

    @Test fun aResolvedRequestTakesNoAnswerAnyMore() {
        val filter = PolicyFilter()
        filter.fromServer("""{"id":7,"method":"item/fileChange/requestApproval","params":{}}""")
        filter.fromServer("""{"method":"serverRequest/resolved","params":{"requestId":7}}""")
        assertTrue(filter.pendingRequests().isEmpty())
        assertIs<FromPanel.Refuse>(filter.fromPanel(obj("id" to 7L, "result" to obj()), prompts))
    }

    @Test fun aLineThatIsNotTheProtocolIsReportedNotDelivered() {
        val filter = PolicyFilter()
        assertNull(filter.fromServer("   "))
        assertIs<FromServer.ProtocolError>(filter.fromServer("warning: model server not up"))
        assertIs<FromServer.ProtocolError>(filter.fromServer("[1,2]"))
        assertIs<FromServer.ProtocolError>(filter.fromServer("""{"id":1}"""))
    }

    @Test fun aRefusalIsAnsweredTheWayTheDesktopAppAnswers() {
        val filter = PolicyFilter()
        val refused = filter.fromPanel(obj("id" to 1L, "method" to "feedback/upload", "params" to obj()), prompts)
        assertIs<FromPanel.Refuse>(refused)
        assertTrue(isRefusal(refused.refusal))
        assertEquals("the Ragon UI does not send feedback/upload", refused.refusal[FAILED])
    }

    @Test fun threadFoldersAreRememberedAndForgottenWithTheChild() {
        val filter = PolicyFilter()
        filter.fromServer("""{"id":2,"result":{"thread":{"id":"t1","cwd":"/work/a"}}}""")
        assertEquals("/work/a", filter.placeOf("t1"))
        filter.reset()
        assertNull(filter.placeOf("t1"))
    }

    @Test fun airgappedRefusesTheShellCommandAndThePluginInstall() {
        val filter = PolicyFilter()
        val on = object : PlainPrompts() { override fun airgappedOn(threadId: String?) = true }
        val shell = filter.fromPanel(obj("id" to 3L, "method" to "thread/shellCommand", "params" to obj("threadId" to "t", "command" to "ls")), on)
        assertIs<FromPanel.Refuse>(shell)
        assertTrue((shell.refusal[FAILED] as String).startsWith("airgapped is on"))
        assertIs<FromPanel.Refuse>(filter.fromPanel(obj("id" to 4L, "method" to "plugin/install", "params" to obj()), on))
        assertIs<FromPanel.Send>(filter.fromPanel(obj("id" to 5L, "method" to "plugin/install", "params" to obj()), prompts))
    }

    @Test fun theEditorStartsNoAskThreadAndDropsAThreadsOwnPrompt() {
        val filter = PolicyFilter()
        val editor = EditorPrompts(prompt = null, airgapped = false, askRoot = "/nonexistent/ask")
        val ask = filter.fromPanel(obj("id" to 1L, "method" to "thread/start", "params" to obj("prompt" to "ask")), editor)
        assertIs<FromPanel.Refuse>(ask)
        assertEquals(FilterText.NO_ASK_THREADS, ask.refusal[FAILED])
        val drop = filter.fromPanel(obj("id" to 2L, "method" to "thread/start", "params" to obj("baseInstructions" to "x", "modelProvider" to "y", "cwd" to "/p")), editor)
        assertIs<FromPanel.Send>(drop)
        assertEquals(obj("cwd" to "/p"), Json.asObject(drop.message["params"]))
    }

    @Test fun anAskThreadOfTheAppKeepsItsFolderInTheEditorToo() {
        val root = Files.createTempDirectory("ragon-ask").toFile()
        try {
            val askRoot = root.resolve("ask").also { it.mkdirs() }
            val folder = askRoot.resolve("ask-1").also { it.mkdirs() }
            val editor = EditorPrompts(null, false, askRoot.path)
            assertEquals(folder.canonicalPath, AskFolders.folderOf(askRoot.path, "ask-1"))
            assertNull(AskFolders.folderOf(askRoot.path, "../ask-1"))
            val sent = PolicyFilter().fromPanel(
                obj("id" to 1L, "method" to "thread/resume", "params" to obj("threadId" to "ask-1", "cwd" to "/elsewhere", "sandbox" to "danger-full-access")),
                editor,
            )
            assertIs<FromPanel.Send>(sent)
            val params = Json.asObject(sent.message["params"])!!
            assertEquals(folder.canonicalPath, params["cwd"])
            assertEquals("workspace-write", params["sandbox"])
            assertTrue(AskFolders.isWorkFolder(askRoot.path, root.path))
            assertTrue(!AskFolders.isWorkFolder(askRoot.path, folder.path))
        } finally {
            root.deleteRecursively()
        }
    }
}
