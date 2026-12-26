package ai.dreamference.ragon.ide

import javax.swing.JTextArea
import javax.swing.SwingUtilities
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** What a card shows and what its buttons send are one value: through the coordinator, the card and the answer it writes. */
class ApprovalAnswerTest {
    private val command = "item/commandExecution/requestApproval"
    private val fileChange = "item/fileChange/requestApproval"
    private val diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"

    /** `root`: the project folder. */
    private class Rig(root: String = "/work/p") {
        val sent = ArrayList<Pair<Any, Any>>()
        val events = ArrayList<ApprovalEvent>()
        val ids = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1", "itemId" to "i1", "startedAtMs" to 1)
        val c = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any): Boolean = sent.add(id to decision)
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
                override fun notify(event: ApprovalEvent) { events.add(event) }
            },
            object : BufferState { override fun isDirty(fsPath: String) = false },
            { listOf(root) },
            object : FileSystemReader {
                override fun readText(path: String): String? = "a\nb\n"
                override fun realpath(path: String): String? = path
                override fun isSymlink(path: String) = false
            },
        )

        fun ask(method: String, params: Map<String, Any?>): PendingApproval {
            c.handleServerMessage(mapOf("id" to 7, "method" to method, "params" to ids + params))
            return card()
        }

        fun card(): PendingApproval = (c.pendingCommandApprovals() + c.pendingFileApprovals()).single()

        fun item(item: Map<String, Any?>, method: String = "item/started", turn: Any? = "u1") = c.handleServerMessage(
            mapOf("method" to method, "params" to mapOf("threadId" to "t1", "turnId" to turn, "item" to mapOf("id" to "i1") + item)))

        fun ran(text: Any?, turn: Any? = "u1") = item(mapOf("type" to "commandExecution", "command" to text), turn = turn)
        fun changes(list: Any?, turn: Any? = "u1") = item(mapOf("type" to "fileChange", "changes" to list), turn = turn)
        fun patched(list: Any?, turn: Any? = "u1") = c.handleServerMessage(mapOf("method" to "item/fileChange/patchUpdated",
            "params" to ids + mapOf("turnId" to turn, "changes" to list)))

        fun answer(card: PendingApproval, decision: String): AnswerResult =
            if (card.kind == ApprovalKind.FILE_CHANGE) c.answerFileChange(card, decision)
            else c.answerCommand(card, decision)
    }

    private fun onEdt(block: () -> Unit) {
        var failure: Throwable? = null
        SwingUtilities.invokeAndWait { try { block() } catch (t: Throwable) { failure = t } }
        failure?.let { throw it }
    }

    private fun textOf(card: ApprovalCard) = (card.scroll.viewport.view as JTextArea).text

    /** Draws the pending request, checks that Accept is on and sends `accept`, or that it is off, sends nothing and only Decline goes. */
    private fun assertAccepts(expected: Boolean, rig: Rig, name: String): String {
        val shown = rig.card()
        val card = ApprovalCard(shown) { rig.answer(shown, it) }
        assertEquals(expected, card.accept.isEnabled, "$name: ${textOf(card)}")
        card.accept.doClick()
        if (!expected) {
            assertTrue(rig.answer(shown, "accept") is AnswerResult.Lost, name)
            assertEquals(emptyList(), rig.sent, name)
            card.decline.doClick()
        }
        assertEquals(listOf<Pair<Any, Any>>(7 to if (expected) "accept" else "decline"), rig.sent, name)
        return textOf(card)
    }

    private fun change(path: Any?, kind: Any?, vararg more: Pair<String, Any?>) = mapOf("path" to path, "kind" to kind, "diff" to diff) + more
    private fun update(vararg more: Pair<String, Any?>) = mapOf<String, Any?>("type" to "update") + more

    /** A copy of the cases the other cards are held to (ragon-rs/web/vectors/approval-scope.json). */
    @Test fun theSharedCases() = onEdt {
        val file = Json.asObject(Json.parse(javaClass.getResource("/approval-scope.json")!!.readText()))!!
        val cases = (file["cases"] as List<*>).map { Json.asObject(it)!! }
        assertTrue(cases.size >= 70)
        for (case in cases) {
            val name = case["name"] as String
            // The project is the whole disk here: a place outside the project is refused by a rule of the plugin's own.
            val rig = Rig("/")
            case["ran"]?.let { rig.ran(it) }
            if ("changes" in case) rig.changes(case["changes"])
            rig.ask(case["method"] as String, Json.asObject(case["params"])!!)
            val text = assertAccepts(case["approve"] == true, rig, name)
            val shown = Json.asObject(case["shown"])!!
            val words = listOf(shown["command"], shown["reason"]) + (shown["lines"] as List<*>).map { (it as List<*>)[1] }
            for (word in words) assertTrue(word as String in text, "$name: $word in $text")
            for (line in shown["files"] as List<*>) for (part in operation(line as String)) assertTrue(part in text.lines(), "$name: $part in $text")
            for (field in shown["unshown"] as List<*>) {
                val said = if (field == "files") ApprovalText.WAITING_FOR_DETAILS else field as String
                assertTrue(said in text, "$name: $said in $text")
            }
        }
    }

    /** The lines this card has for a file line of the shared cases; a place in the project is named from its folder. */
    private fun operation(line: String): List<String> {
        val (verb, rest) = line.split(" ", limit = 2)
        if (verb != "Move") return listOf("$verb: $rest")
        val (from, to) = rest.split(" to ")
        return listOf("Move from: $from", "Move to: ${to.removePrefix("/")}")
    }

    @Test fun eachOperationIsNamedOnTheFirstCardAndOnTheRefreshedOne() = onEdt {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", mapOf("type" to "add")), change("b.txt", update("move_path" to "/work/p/c.txt"))))
        val first = rig.ask(fileChange, emptyMap())
        assertEquals(listOf("Ragon wants to change files", "Create: a.txt", "Move from: b.txt\nMove to: c.txt"), ApprovalText.cardLines(first))
        // The same path, another operation: a new card, and the old one answers nothing.
        rig.patched(listOf(change("a.txt", mapOf("type" to "delete")), change("b.txt", update())))
        assertEquals(listOf("Ragon wants to change files", "Delete: a.txt", "Change: b.txt"), ApprovalText.cardLines(rig.card()))
        assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval)
        assertEquals("staleCard", (rig.answer(first, "accept") as AnswerResult.Lost).reason)
        assertAccepts(true, rig, "refreshed")
    }

    @Test fun aFileNameCannotAddALineOrHideACharacter() {
        val rig = Rig()
        rig.changes(listOf(change("a\nCreate: b\u202e.txt", mapOf("type" to "delete"))))
        assertEquals("Delete: a\\nCreate: b\\u{202e}.txt", ApprovalText.cardLines(rig.ask(fileChange, emptyMap())).last())
    }

    @Test fun aListWithAnythingUnreadableIsNotAcceptedFirstOrAsAReplacement() = onEdt {
        val good = change("a.txt", mapOf("type" to "add"))
        val bad = mapOf(
            "a field of the entry" to change("b.txt", update(), "mode" to "0777"),
            "a field of the operation" to change("b.txt", update("mode" to "0777")),
            "a new file that moves" to change("b.txt", mapOf("type" to "add", "move_path" to "c.txt")),
            "a new file that moves, older name" to change("b.txt", mapOf("type" to "add", "movePath" to "c.txt")),
            "a deleted file that moves" to change("b.txt", mapOf("type" to "delete", "move_path" to "c.txt")),
            "content of another protocol" to change("b.txt", mapOf("type" to "delete", "content" to "x")),
            "two targets" to change("b.txt", update("move_path" to "c.txt", "movePath" to "d.txt")),
            "a target that is no text" to change("b.txt", update("move_path" to 7)),
            "an operation that is not known" to change("b.txt", mapOf("type" to "link")),
            // The shared cases refuse an operation that is one word, and no server of this plugin has sent one.
            "an operation that is only a word" to change("b.txt", "update"),
        )
        for ((name, entry) in bad) for (list in listOf(listOf(entry), listOf(good, entry), listOf(entry, good))) {
            val first = Rig()
            first.changes(list)
            first.ask(fileChange, emptyMap())
            val text = assertAccepts(false, first, name)
            assertTrue(ApprovalText.WAITING_FOR_DETAILS in text && "a.txt" !in text, "$name: $text")

            for (replace in listOf<(Rig) -> Unit>({ it.patched(list) }, { it.changes(list) })) {
                val later = Rig()
                later.changes(listOf(good))
                val old = later.ask(fileChange, emptyMap())
                assertFalse(old.acceptDisabled, name)
                replace(later)
                assertTrue(later.answer(old, "accept") is AnswerResult.Lost, name)
                assertTrue("a.txt" !in assertAccepts(false, later, "$name, replaced"), name)
            }
        }
    }

    @Test fun aListWhoseNewestMessageNamesNoTurnIsNotAccepted() = onEdt {
        val good = listOf(change("a.txt", mapOf("type" to "add")))
        for (turn in listOf(null, 7)) for (replace in listOf<(Rig) -> Unit>({ it.patched(good, turn) }, { it.changes(good, turn) })) {
            val rig = Rig()
            rig.changes(good)
            rig.ask(fileChange, emptyMap())
            replace(rig)
            assertAccepts(false, rig, "turn $turn")
        }
    }

    @Test fun theOlderFormsOfAnOperationStayReadable() = onEdt {
        for ((kind, lines) in listOf(
            mapOf("type" to "add", "move_path" to null) to "Create: a.txt",
            update("movePath" to "b.txt") to "Move from: a.txt\nMove to: b.txt",
            update("movePath" to "b.txt", "move_path" to "b.txt") to "Move from: a.txt\nMove to: b.txt",
            update("move_path" to null, "mode" to null) to "Change: a.txt",
        )) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", kind, "note" to null)))
            rig.ask(fileChange, emptyMap())
            assertTrue(lines in assertAccepts(true, rig, "$kind"), "$kind")
        }
    }

    private val amendment = mapOf("acceptWithExecpolicyAmendment" to mapOf("execpolicy_amendment" to listOf("ls")))

    @Test fun acceptNeedsARequestThatOffersExactlyIt() = onEdt {
        val offers = listOf<Pair<Any?, Boolean>>(
            null to true,
            listOf("accept", "cancel") to true,
            listOf("accept", amendment, "cancel") to true,
            emptyList<Any>() to false,
            listOf("decline", "cancel") to false,
            listOf("acceptForSession", "cancel") to false,
            listOf(amendment, "cancel") to false,
            listOf(mapOf("accept" to emptyMap<String, Any?>())) to false,
            listOf("Accept", "accept ") to false,
            "accept" to false,
            mapOf("accept" to true) to false,
            true to false,
            listOf("accept", 7) to false,
            listOf(null, "accept") to false,
        )
        for (method in listOf(command, fileChange)) for ((offer, expected) in offers) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", mapOf("type" to "add"))))
            rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("availableDecisions" to offer))
            val text = assertAccepts(expected, rig, "$method $offer")
            if (!expected && (offer as? List<*>)?.all { it is String || it is Map<*, *> } == true) {
                assertTrue("does not offer to be accepted once" in text, text)
            }
        }
    }

    @Test fun theAnswerForASessionNeedsItsOwnOffer() {
        for (method in listOf(command, fileChange)) for ((offer, sent) in listOf(
            null to true, listOf("acceptForSession") to true, listOf("accept") to false, "acceptForSession" to false,
        )) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", mapOf("type" to "add"))))
            val card = rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("availableDecisions" to offer))
            assertEquals(sent, rig.answer(card, "acceptForSession") is AnswerResult.Won, "$method $offer")
            assertEquals(sent, rig.sent.isNotEmpty(), "$method $offer")
        }
    }

    @Test fun theDiffDoesNotAcceptWhatTheRequestDoesNotOfferOrTheDiffDoesNotShow() {
        for (params in listOf(mapOf("availableDecisions" to listOf("decline")), mapOf("newGrant" to true), mapOf("grantRoot" to "/srv/shared"))) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update())))
            rig.ask(fileChange, params)
            val preview = rig.c.preview("t1", "i1")!!
            assertFalse(preview.acceptOffered, "$params")
            assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Lost, "$params")
            assertTrue(rig.c.answerFromDiff("t1", "i1", "accept", 7, rig.c.revisionOf("t1", "i1")!!) is AnswerResult.Lost, "$params")
            assertEquals(emptyList(), rig.sent, "$params")
            assertTrue(rig.c.answerFromDiff(preview, "decline") is AnswerResult.Won, "$params")
        }
    }

    private val host = mapOf<String, Any?>("host" to "files.example", "protocol" to "https")

    @Test fun aNetworkCardNamesTheCommandThatAsks() = onEdt {
        val rig = Rig()
        rig.ran("curl x")
        rig.ask(command, mapOf("networkApprovalContext" to host))
        assertEquals("Ragon requests network access to files.example (https)\nCommand: curl x", assertAccepts(true, rig, "known command"))
    }

    @Test fun aHostWithNoCommandIsShownAsAHost() = onEdt {
        for (turn in listOf(null, "u0")) {
            val rig = Rig()
            // An item of another turn is not the one the request names.
            turn?.let { rig.ran("curl x", it) }
            rig.ask(command, mapOf("networkApprovalContext" to host))
            assertEquals("Ragon requests network access to files.example (https)", assertAccepts(true, rig, "host only"))
        }
    }

    @Test fun aCommandThatComesOrChangesAfterTheCardMakesANewCard() = onEdt {
        val rig = Rig()
        val bare = rig.ask(command, mapOf("networkApprovalContext" to host))
        for (text in listOf("curl x", "curl y")) {
            val old = rig.card()
            rig.ran(text)
            assertTrue("Command: $text" in ApprovalText.cardLines(rig.card()))
            assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval)
            // The panel's own way back: it answers for the card it drew.
            assertEquals("staleCard", (rig.answer(old, "accept") as AnswerResult.Lost).reason)
        }
        assertEquals("staleCard", (rig.answer(bare, "accept") as AnswerResult.Lost).reason)
        assertEquals(emptyList(), rig.sent)
        assertAccepts(true, rig, "newest")
    }

    @Test fun aCommandWhoseNewestMessageCannotBeReadIsNotAccepted() = onEdt {
        for (newest in listOf<(Rig) -> Unit>({ it.ran(null) }, { it.ran(listOf("curl", "y")) }, { it.ran(" ") }, { it.ran("curl y", null) })) {
            val rig = Rig()
            rig.ran("curl x")
            rig.ask(command, mapOf("networkApprovalContext" to host))
            newest(rig)
            assertTrue("curl" !in assertAccepts(false, rig, "unreadable command"))
        }
    }

    @Test fun aHostNeedsItsProtocol() = onEdt {
        for (context in listOf(host - "protocol", host + ("protocol" to null), host + ("protocol" to "quic"), host - "host", host + ("host" to " "), emptyMap())) {
            for (known in listOf(true, false)) {
                val rig = Rig()
                if (known) rig.ran("curl x")
                rig.ask(command, mapOf("networkApprovalContext" to context))
                val text = assertAccepts(false, rig, "$context")
                assertTrue("networkApprovalContext." in text, text)
            }
        }
    }

    @Test fun aRequestSentAgainWithTheSameIdIsAnotherCard() {
        val rig = Rig()
        val old = rig.ask(command, mapOf("command" to "ls"))
        rig.ask(command, mapOf("command" to "rm x"))
        assertEquals("staleCard", (rig.answer(old, "accept") as AnswerResult.Lost).reason)
        // Also when the kind of request changed: one id has one answer.
        rig.changes(listOf(change("a.txt", mapOf("type" to "add"))))
        rig.ask(fileChange, emptyMap())
        assertTrue(rig.answer(old, "accept") is AnswerResult.Lost)
        assertEquals(emptyList(), rig.sent)
        assertEquals(ApprovalKind.FILE_CHANGE, rig.card().kind)
    }

    @Test fun aFolderThatIsOnlyBlanksIsNamedAndNotAccepted() = onEdt {
        for ((method, field) in listOf(command to "cwd", fileChange to "grantRoot")) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", mapOf("type" to "add"))))
            rig.ask(method, mapOf("command" to "ls").filter { method == command } + (field to " "))
            assertTrue(field in assertAccepts(false, rig, field))
        }
    }

    @Test fun aDiffNamesTheOperationAndAcceptsWhatItShows() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update("move_path" to "b.txt"))))
        rig.ask(fileChange, mapOf("availableDecisions" to listOf("accept", "decline")))
        val preview = rig.c.preview("t1", "i1")!!
        assertEquals("Move from: a.txt\nMove to: b.txt", (preview.view as ApprovalCoordinator.DiffView.Files).files.single().operation)
        assertTrue(preview.acceptOffered)
        assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Won)
    }

    @Test fun manyCommandsNeverStopApprovalsAndAForgottenOneIsNotShownAsAHost() = onEdt {
        fun long(): Rig = Rig().also { rig ->
            for (n in 0..5000) rig.item(mapOf("type" to "commandExecution", "id" to "c$n", "command" to "run $n"))
        }
        val plain = long()
        plain.ask(command, mapOf("command" to "ls"))
        assertAccepts(true, plain, "a command of its own")
        val last = long()
        last.ask(command, mapOf("itemId" to "c5000", "networkApprovalContext" to host))
        assertTrue("Command: run 5000" in assertAccepts(true, last, "the newest"))
        val first = long()
        first.ask(command, mapOf("itemId" to "c0", "networkApprovalContext" to host))
        assertAccepts(false, first, "one whose text is no longer held")
        val unknown = long()
        unknown.ask(command, mapOf("itemId" to "network#1", "networkApprovalContext" to host))
        assertAccepts(true, unknown, "a host with no item")
    }
}
