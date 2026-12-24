package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** What the tool window's conversation shows of the messages between Ragon and the editor. */
class TranscriptTest {
    private fun message(method: String, vararg params: Pair<String, Any?>) = mapOf("method" to method, "params" to mapOf(*params))
    private fun item(method: String, thread: String, vararg item: Pair<String, Any?>) =
        message(method, "threadId" to thread, "turnId" to "u", "item" to mapOf(*item))
    private fun delta(id: String, text: String) = message("item/agentMessage/delta", "threadId" to "t", "turnId" to "u", "itemId" to id, "delta" to text)

    private fun shown(vararg messages: Map<String, Any?>): String {
        val transcript = Transcript { "t" }
        return messages.mapNotNull(transcript::message).joinToString("")
    }

    @Test fun aTurnReadsAsAConversationWithoutProtocolMessages() {
        val transcript = Transcript { "t" }
        val text = transcript.user("fix the sum\nplease") + listOf(
            message("remoteControl/status/changed", "status" to "disabled", "serverName" to "my-computer"),
            mapOf("method" to "thread/status/changed", "emittedAtMs" to 1L, "params" to mapOf("threadId" to "t", "status" to mapOf("type" to "active"))),
            message("hook/started", "threadId" to "t", "run" to mapOf("id" to "h")),
            item("item/started", "t", "type" to "userMessage", "id" to "m"),
            delta("a1", "I look at "), delta("a1", "the file."),
            item("item/completed", "t", "type" to "agentMessage", "id" to "a1", "text" to "I look at the file."),
            item("item/started", "t", "type" to "commandExecution", "id" to "c", "command" to "cat cart.py"),
            item("item/completed", "t", "type" to "commandExecution", "id" to "c", "command" to "cat cart.py", "aggregatedOutput" to "x"),
            mapOf("id" to 7, "method" to "item/fileChange/requestApproval", "params" to mapOf("threadId" to "t", "itemId" to "f")),
            item("item/started", "t", "type" to "fileChange", "id" to "f", "status" to "inProgress", "changes" to listOf(mapOf("path" to "cart.py"))),
            item("item/completed", "t", "type" to "fileChange", "id" to "f", "status" to "completed", "changes" to listOf(mapOf("path" to "cart.py"))),
            item("item/completed", "t", "type" to "agentMessage", "id" to "a2", "text" to "Done."),
            message("turn/completed", "threadId" to "t", "turn" to mapOf("id" to "u", "status" to "completed")),
            mapOf("id" to "9", "result" to mapOf("thread" to mapOf("id" to "t"))),
        ).mapNotNull(transcript::message).joinToString("")
        assertEquals("> fix the sum\n> please\nI look at the file.\n$ cat cart.py\nRagon changed cart.py\nDone.\n", text)
    }

    @Test fun aLineInTheMiddleOfAnAnswerStandsOnItsOwn() {
        val transcript = Transcript { "t" }
        val text = transcript.message(delta("a", "one")) + transcript.line("a notice") +
            transcript.message(delta("a", "two")) + transcript.message(delta("b", "three")) +
            (transcript.message(item("item/completed", "t", "type" to "agentMessage", "id" to "a", "text" to "onetwo")) ?: "") +
            transcript.message(item("item/completed", "t", "type" to "agentMessage", "id" to "b", "text" to "three"))
        assertEquals("one\na notice\ntwo\nthree\n", text)
    }

    @Test fun whatGoesWrongIsShown() {
        assertEquals(
            "the node is away\ncheck this\nbad key\nline 3\nnot allowed\n",
            shown(
                message("error", "threadId" to "t", "turnId" to "u", "willRetry" to false, "error" to mapOf("message" to "the node is away")),
                message("warning", "threadId" to null, "message" to "check this"),
                message("configWarning", "summary" to "bad key", "details" to "line 3"),
                mapOf("id" to 3) + refusal("not allowed"),
            ),
        )
    }

    /** The plugin module needs an IDE to run, so its one way into the window is held here. */
    @Test fun thePluginShowsMessagesOnlyThroughTheTranscript() {
        val plugin = File(repoRoot(), "ide/jetbrains/plugin/src/main/kotlin").walk().filter { it.extension == "kt" }.toList()
        assertTrue(plugin.isNotEmpty())
        assertEquals(emptyList(), plugin.filter { "Json.stringify" in it.readText() }.map { it.name })
        val service = plugin.single { it.name == "RagonProjectService.kt" }.readText()
        assertEquals(1, Regex("transcript\\.text\\(\\)").findAll(service).count())
        assertEquals(1, service.split("it.logText(").size - 1)
    }

    @Test fun aNoticeThatComesAgainIsShownOnce() {
        val (start, thread) = message("configWarning", "summary" to "bad key\n  line 3", "details" to null) to
            message("warning", "threadId" to "t", "message" to "bad key\n  line 3")
        assertEquals("bad key\n  line 3\n", shown(start, thread, thread))
        assertEquals("away\naway\n", (1..2).map { message("error", "threadId" to "t", "error" to mapOf("message" to "away")) }.let { shown(*it.toTypedArray()) })
    }

    @Test fun aSubAgentsThreadAndARejectedChangeAreNotPartOfTheConversation() {
        assertEquals(
            "",
            shown(
                item("item/completed", "other", "type" to "agentMessage", "id" to "x", "text" to "inner"),
                item("item/completed", "t", "type" to "fileChange", "id" to "f", "status" to "declined", "changes" to listOf(mapOf("path" to "a"))),
            ),
        )
    }
}
