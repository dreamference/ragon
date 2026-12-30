package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** An answer tells the bridge what its card showed, and a refusal of the bridge brings the question back. */
class ApprovalSeenTest {
    private class Rig {
        val sent = ArrayList<Triple<Any, Any, Map<String, Any?>>>()
        val events = ArrayList<ApprovalEvent>()
        val c = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean = sent.add(Triple(id, decision, seen))
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
                override fun notify(event: ApprovalEvent) { events.add(event) }
            },
            object : BufferState { override fun isDirty(fsPath: String) = false },
            { listOf("/") },
            object : FileSystemReader {
                override fun readText(path: String): String? = "a\nb\n"
                override fun realpath(path: String): String? = path
                override fun isSymlink(path: String) = false
            },
        )

        init { hear(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "t1", "cwd" to "/")))) }

        fun hear(message: Map<String, Any?>) = c.handleServerMessage(message)
        fun cards(): List<PendingApproval> = c.pendingFileApprovals() + c.pendingCommandApprovals()
        fun answer(card: PendingApproval, decision: String): AnswerResult =
            if (card.kind == ApprovalKind.FILE_CHANGE) c.answerFileChange(card, decision) else c.answerCommand(card, decision)
    }

    private fun canonical(value: Any?) = Json.stringify(Json.ordered(value))
    private val command = mapOf<String, Any?>("id" to 7L, "method" to "item/commandExecution/requestApproval",
        "params" to mapOf("threadId" to "t1", "turnId" to "u1", "itemId" to "c1", "command" to "ls"))

    /** The bridge approves only what it holds itself, field by field: the shared orders say what that is. */
    @Test fun anApprovalSaysWhatItsCardShowedAsTheBridgeHoldsIt() {
        val file = File(System.getProperty("ragon.repo"), "ragon-rs/web/vectors/approval-scope.json")
        val orders = (Json.asObject(Json.parse(file.readText()))!!["orders"] as List<*>).map { Json.asObject(it)!! }
        var withItem = 0
        var without = 0
        for (case in orders) {
            val before = (case["before"] as List<*>).map { Json.asObject(it)!! }
            if (before.any { "result" in it }) continue  // thread/resume: the plug-in never asks for one
            val rig = Rig()
            before.forEach(rig::hear)
            val card = rig.cards().singleOrNull()?.takeIf { !it.acceptDisabled } ?: continue
            assertTrue(rig.answer(card, "accept") is AnswerResult.Won, "${case["name"]}")
            assertEquals(canonical(case["seen"]), canonical(rig.sent.single().third), "${case["name"]}")
            if (Json.asObject(case["seen"])!!["item"] == null) without++ else withItem++
        }
        assertTrue(withItem > 0 && without > 0, "$withItem with an item, $without without")
    }

    @Test fun aMoveAndACommandOfTheItemAreNamedAsTheBridgeNamesThem() {
        val ids = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1")
        val move = Rig()
        move.hear(mapOf("method" to "item/started", "params" to ids + ("item" to mapOf("type" to "fileChange", "id" to "f1", "status" to "inProgress",
            "changes" to listOf(mapOf("path" to "a.txt", "kind" to mapOf("type" to "update", "move_path" to "b.txt"), "diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"))))))
        val change = ids + mapOf("itemId" to "f1", "startedAtMs" to 1L)
        move.hear(mapOf("id" to 7L, "method" to "item/fileChange/requestApproval", "params" to change))
        assertTrue(move.answer(move.cards().single(), "accept") is AnswerResult.Won)
        assertEquals(canonical(mapOf("method" to "item/fileChange/requestApproval", "params" to change,
            "item" to mapOf("changes" to listOf(mapOf("path" to "a.txt", "kind" to mapOf("type" to "update", "move_path" to "b.txt")))))),
            canonical(move.sent.single().third))

        val network = Rig()
        network.hear(mapOf("method" to "item/started", "params" to ids + ("item" to
            mapOf("type" to "commandExecution", "id" to "c1", "status" to "inProgress", "command" to "curl example.com"))))
        val host = ids + mapOf("itemId" to "c1", "networkApprovalContext" to mapOf("host" to "example.com", "protocol" to "https"))
        network.hear(mapOf("id" to 7L, "method" to "item/commandExecution/requestApproval", "params" to host))
        assertTrue(network.answer(network.cards().single(), "accept") is AnswerResult.Won)
        assertEquals(canonical(mapOf("method" to "item/commandExecution/requestApproval", "params" to host, "item" to mapOf("command" to "curl example.com"))),
            canonical(network.sent.single().third))
    }

    /** The request still waits at the server: without its card nobody could answer it any more. */
    @Test fun aRefusalOfTheBridgeBringsTheCardBackToBeDeclined() {
        val rig = Rig()
        rig.hear(command)
        assertTrue(rig.answer(rig.cards().single(), "accept") is AnswerResult.Won)
        assertEquals(emptyList(), rig.cards())
        rig.hear(mapOf(FAILED to "this request has changed since it was shown", "id" to 7L))
        val back = rig.cards().single()
        assertEquals(back, (rig.events.last() as ApprovalEvent.Pending).approval)
        assertTrue(back.acceptDisabled)
        assertTrue(rig.answer(back, "accept") is AnswerResult.Lost)
        assertTrue(rig.answer(back, "decline") is AnswerResult.Won)
        assertEquals(listOf<Any>("accept", "decline"), rig.sent.map { it.second })
    }

    @Test fun aRefusalBringsNothingBackThatHasEndedOrThatWasNeverAnswered() {
        val refused = mapOf<String, Any?>(FAILED to "no", "id" to 7L)
        val ended = listOf(
            mapOf<String, Any?>("method" to "serverRequest/resolved", "params" to mapOf("threadId" to "t1", "requestId" to 7L)),
            mapOf<String, Any?>("method" to "turn/completed", "params" to mapOf("threadId" to "t1", "turn" to mapOf("id" to "u1"))),
        )
        for (end in ended) {
            val rig = Rig()
            rig.hear(command)
            rig.answer(rig.cards().single(), "accept")
            rig.hear(end)
            rig.hear(refused)
            assertEquals(emptyList(), rig.cards(), "$end")
        }
        val replaced = Rig()
        replaced.hear(command)
        replaced.answer(replaced.cards().single(), "accept")
        val next = command + ("params" to mapOf("threadId" to "t1", "turnId" to "u1", "itemId" to "c2", "command" to "pwd"))
        replaced.hear(next)
        replaced.hear(refused)
        assertEquals("pwd", replaced.cards().single().command)
        val other = Rig()
        other.hear(command)
        other.hear(mapOf(FAILED to "no", "id" to 8L))
        other.hear(mapOf(FAILED to "no"))
        assertEquals(1, other.cards().size)
        assertNull(other.events.filterIsInstance<ApprovalEvent.Resolved>().firstOrNull())
        val reset = Rig()
        reset.hear(command)
        reset.answer(reset.cards().single(), "accept")
        reset.c.reset()
        reset.hear(refused)
        assertEquals(emptyList(), reset.cards())
    }
}
