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
        val listed = "does not offer to be accepted once"
        val offers = listOf<Pair<Any?, Boolean>>(
            null to true,
            listOf("accept", "cancel") to true,
            listOf("accept", amendment, "cancel") to true,
            emptyList<Any>() to false,
            listOf("decline", "cancel") to false,
            listOf("acceptForSession", "cancel") to false,
            listOf(amendment, "cancel") to false,
            listOf(mapOf("accept" to emptyMap<String, Any?>())) to false,
            "accept" to false,
            mapOf("accept" to true) to false,
            true to false,
            listOf("accept", 7) to false,
            listOf(null, "accept") to false,
        )
        for (method in listOf(command, fileChange)) for ((offer, expected) in offers) {
            // The answer that keeps a rule is one of a command's answers only.
            if (method == fileChange && (offer as? List<*>)?.contains(amendment) == true) continue
            val rig = Rig()
            rig.changes(listOf(change("a.txt", mapOf("type" to "add"))))
            rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("availableDecisions" to offer))
            val text = assertAccepts(expected, rig, "$method $offer")
            val readable = offer is List<*> && offer.none { it == null || it is Number || it == mapOf("accept" to emptyMap<String, Any?>()) }
            if (!expected) assertTrue((if (readable) listed else "availableDecisions") in text, text)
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

    /** No way to accept is left: not the card, not the wider answer, not the diff's button or what sends it. Declining is. */
    private fun assertNoAcceptAnywhere(rig: Rig, name: String): String {
        val shown = rig.card()
        for (decision in listOf("accept", "acceptForSession")) assertTrue(rig.answer(shown, decision) is AnswerResult.Lost, "$name: $decision")
        if (shown.kind == ApprovalKind.FILE_CHANGE) assertNoAcceptInTheDiff(rig, name)
        return assertAccepts(false, rig, name)
    }

    private fun assertNoAcceptInTheDiff(rig: Rig, name: String) {
        val preview = rig.c.preview("t1", "i1")
        if (preview != null) assertFalse(preview.acceptOffered, name)
        for (decision in listOf("accept", "acceptForSession")) {
            if (preview != null) assertTrue(rig.c.answerFromDiff(preview, decision) is AnswerResult.Lost, "$name: $decision")
            assertTrue(rig.c.answerFromDiff("t1", "i1", decision, 7, rig.c.revisionOf("t1", "i1")!!) is AnswerResult.Lost, "$name: $decision by number")
        }
        assertEquals(emptyList(), rig.sent, name)
    }

    @Test fun aDiffWindowThatDoesNotShowTheWholeRequestHasNoAccept() = onEdt {
        val one = change("a.txt", update())
        val rows = listOf<Triple<String, List<Any?>, Map<String, Any?>>>(
            Triple("two files", listOf(one, change("b.txt", mapOf("type" to "delete"))), emptyMap()),
            Triple("a file twice", listOf(one, one), emptyMap()),
            Triple("a file that cannot be rebuilt", listOf(one, change("b.txt", update(), "diff" to "@@ -1,1 +1,1 @@\n-zzz\n+y\n")), emptyMap()),
            Triple("only a raw patch", listOf(change("b.txt", update(), "diff" to "@@ -1,1 +1,1 @@\n-zzz\n+y\n")), emptyMap()),
            Triple("a reason", listOf(one), mapOf("reason" to "to save")),
            Triple("a reason of blanks", listOf(one), mapOf("reason" to " ")),
            Triple("a folder", listOf(one), mapOf("grantRoot" to "/srv/shared")),
        )
        for ((name, list, params) in rows) {
            val first = Rig()
            first.changes(list)
            first.ask(fileChange, params)
            assertNoAcceptInTheDiff(first, name)
            // The card shows all of it, and is where it is accepted.
            assertAccepts(true, first, name)

            val later = Rig()
            later.changes(listOf(change("z.txt", update())))
            later.ask(fileChange, params)
            val old = later.c.preview("t1", "i1")!!
            later.patched(list)
            assertFalse(old.acceptOffered, "$name, a window of the list before")
            assertTrue(later.c.answerFromDiff(old, "accept") is AnswerResult.Lost, name)
            assertNoAcceptInTheDiff(later, "$name, refreshed")
            assertTrue(later.c.answerFromDiff(later.c.preview("t1", "i1")!!, "decline") is AnswerResult.Won, name)
        }
        // From several files to one: a new window shows all of it.
        val rig = Rig()
        rig.changes(listOf(one, change("b.txt", update())))
        rig.ask(fileChange, emptyMap())
        rig.patched(listOf(one))
        val preview = rig.c.preview("t1", "i1")!!
        assertTrue(preview.acceptOffered)
        assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Won)
    }

    @Test fun aDiffWindowWithNoAcceptPointsToTheCard() {
        val pointer = "This window does not show the whole request: answer it on its card"
        for ((params, more) in listOf(emptyMap<String, Any?>() to "", mapOf("reason" to "to save") to " · $pointer")) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update("move_path" to "b.txt"))))
            rig.ask(fileChange, params)
            val preview = rig.c.preview("t1", "i1")!!
            assertEquals("Move from: a.txt, Move to: b.txt$more", preview.title((preview.view as ApprovalCoordinator.DiffView.Files).files.single()))
            assertEquals("b.txt$more", preview.title("b.txt"))
            if (more.isNotEmpty()) assertEquals(pointer, ApprovalText.refusal(rig.c.answerFromDiff(preview, "accept") as AnswerResult.Lost))
        }
        // Nothing waits: the window is a plain look at the change.
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update()), change("b.txt", update())))
        val preview = rig.c.preview("t1", "i1")!!
        assertEquals(listOf("a.txt", "b.txt"), (preview.view as ApprovalCoordinator.DiffView.Files).files.map { preview.title(it) })
    }

    @Test fun aDiffWindowOfARequestThatWasSentAgainHasNoAccept() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update())))
        rig.ask(fileChange, emptyMap())
        val old = rig.c.preview("t1", "i1")!!
        assertTrue(old.acceptOffered)
        rig.ask(fileChange, mapOf("reason" to "to save"))
        assertFalse(old.acceptOffered)
        assertTrue(rig.c.answerFromDiff(old, "accept") is AnswerResult.Lost)
        assertEquals(emptyList(), rig.sent)
    }

    private val hostRule = mapOf("applyNetworkPolicyAmendment" to mapOf("network_policy_amendment" to mapOf("host" to "h.example", "action" to "allow")))

    @Test fun oneAnswerThatCannotBeReadTakesAcceptAwayEverywhere() = onEdt {
        fun rule(value: Any?) = mapOf("applyNetworkPolicyAmendment" to mapOf("network_policy_amendment" to value))
        fun prefix(value: Any?) = mapOf("acceptWithExecpolicyAmendment" to mapOf("execpolicy_amendment" to value))
        val unreadable = listOf<Any?>(
            7, true, null, emptyList<Any>(), "Accept", "accept ", "", "approved", "acceptAlways",
            emptyMap<String, Any?>(), mapOf("accept" to true), mapOf("accept" to emptyMap<String, Any?>()), mapOf("newAnswer" to mapOf("all" to true)),
            mapOf("acceptWithExecpolicyAmendment" to null), mapOf("acceptWithExecpolicyAmendment" to listOf("ls")),
            prefix(null), prefix("ls"), prefix(emptyList<Any>()), prefix(listOf("ls", 7)),
            mapOf("acceptWithExecpolicyAmendment" to mapOf("execpolicy_amendment" to listOf("ls"), "scope" to "all")),
            rule(null), rule("h.example"), rule(mapOf("host" to "h.example")), rule(mapOf("host" to 7, "action" to "allow")),
            rule(mapOf("host" to " ", "action" to "allow")), rule(mapOf("host" to "h.example", "action" to "always")),
            rule(mapOf("host" to "h.example", "action" to "allow", "port" to 1)), amendment + hostRule, amendment + ("note" to "x"),
        )
        // A file request has no answer that keeps a rule.
        for ((method, members) in listOf(command to unreadable, fileChange to unreadable + listOf(amendment, hostRule))) {
            for (member in members) for (offer in listOf(listOf("accept", "acceptForSession", member), listOf(member, "accept", "acceptForSession"))) {
                val rig = Rig()
                rig.changes(listOf(change("a.txt", update())))
                rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("availableDecisions" to offer))
                val name = "$method ${Json.stringify(offer)}"
                assertTrue("availableDecisions" in assertNoAcceptAnywhere(rig, name), name)
            }
        }
        for (member in listOf(amendment, hostRule, "acceptForSession", "decline", "cancel")) {
            val rig = Rig()
            rig.ask(command, mapOf("command" to "ls", "availableDecisions" to listOf(member, "accept")))
            assertAccepts(true, rig, "$member")
        }
    }

    @Test fun aFieldOfTheOtherRequestIsNamedAndNotAccepted() = onEdt {
        val ofACommand = mapOf<String, Any?>(
            "kind" to "command", "approvalId" to "a1", "environmentId" to "local", "command" to "ls", "cwd" to "/work",
            "networkApprovalContext" to host, "commandActions" to listOf(mapOf("type" to "unknown", "command" to "ls")),
            "additionalPermissions" to mapOf("network" to mapOf("enabled" to true)),
            "proposedExecpolicyAmendment" to listOf("ls"), "proposedNetworkPolicyAmendments" to emptyList<Any>(),
        )
        for ((field, value) in ofACommand) {
            val first = Rig()
            first.changes(listOf(change("a.txt", update())))
            first.ask(fileChange, mapOf(field to value))
            assertTrue("Other field $field: " in assertNoAcceptAnywhere(first, field), field)
            val later = Rig()
            later.changes(listOf(change("a.txt", update())))
            later.ask(fileChange, mapOf(field to value))
            later.patched(listOf(change("b.txt", update())))
            assertTrue("Other field $field: " in assertNoAcceptAnywhere(later, "$field, refreshed"), field)
        }
        val rig = Rig()
        rig.ask(command, mapOf("command" to "ls", "grantRoot" to "/srv"))
        assertTrue("Other field grantRoot: " in assertNoAcceptAnywhere(rig, "grantRoot"))
    }

    @Test fun aFieldThatIsNotShownIsWhatItsNameSays() = onEdt {
        val grant = mapOf("all" to true)
        val common = mapOf<String, Any?>("startedAtMs" to grant)
        for ((method, fields) in listOf(
            fileChange to common,
            command to common + mapOf("approvalId" to grant, "commandActions" to grant, "proposedExecpolicyAmendment" to grant, "proposedNetworkPolicyAmendments" to grant),
        )) for ((field, value) in fields) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update())))
            rig.ask(method, mapOf("command" to "ls").filter { method == command } + (field to value))
            assertTrue("Other field $field: " in assertNoAcceptAnywhere(rig, "$method $field"), field)
        }
        // The server's reading of a command stands in for nothing: without the command it is shown and not accepted.
        val rig = Rig()
        rig.ask(command, mapOf("networkApprovalContext" to host, "commandActions" to listOf(mapOf("type" to "unknown", "command" to "rm x"))))
        assertTrue("rm x" in assertNoAcceptAnywhere(rig, "a reading with no command"))
        val blank = Rig()
        blank.ask(command, mapOf("networkApprovalContext" to host, "command" to " "))
        assertTrue("Other field command: " in assertNoAcceptAnywhere(blank, "a command of blanks beside a host"))
    }

    private fun at(path: String) = mapOf("type" to "path", "path" to path)
    private fun glob(pattern: String) = mapOf("type" to "glob_pattern", "pattern" to pattern)
    private fun special(kind: String, subpath: String? = null) = mapOf("type" to "special", "value" to mapOf("kind" to kind, "subpath" to subpath))
    private fun permits(files: Map<String, Any?>) = mapOf("command" to "ls", "additionalPermissions" to mapOf("fileSystem" to files))

    @Test fun twoPermissionsThatWouldReadTheSameAreNotAccepted() = onEdt {
        val pairs = listOf(
            at("/srv/a\nb") to at("/srv/a\\nb"),
            at("/srv/\u202ea") to at("/srv/\\u{202e}a"),
            at("/tmp") to special("slash_tmp"),
            at("the whole disk") to special("root"),
            at("/srv (pattern)") to glob("/srv"),
            at("the project's folders, docs") to special("project_roots", "docs"),
            at("/srv/a") to at("/srv/a "),
            at("/srv/a b") to at("/srv/a\u00a0b"),
            at("/srv/ab") to at("/srv/a\u00adb"),
            at("/srv/\u00e9") to at("/srv/e\u0301"),
        )
        for ((a, b) in pairs) for ((first, second) in listOf(a to b, b to a)) for (access in listOf("read", "write", "deny")) for (other in listOf(access, "read")) {
            val rig = Rig()
            rig.ask(command, permits(mapOf("entries" to listOf(mapOf("path" to first, "access" to access), mapOf("path" to second, "access" to other)))))
            assertTrue("additionalPermissions.fileSystem" in assertNoAcceptAnywhere(rig, "$first $second $access $other"))
        }
        // The older lists hold paths, and are compared with the entries.
        for (files in listOf(
            mapOf("read" to listOf("/srv/a\nb", "/srv/a\\nb")),
            mapOf("read" to listOf("/srv/a\nb"), "write" to listOf("/srv/a\\nb")),
            mapOf("write" to listOf("/tmp"), "entries" to listOf(mapOf("path" to special("slash_tmp"), "access" to "write"))),
        )) {
            val rig = Rig()
            rig.ask(command, permits(files))
            assertNoAcceptAnywhere(rig, "$files")
        }
    }

    @Test fun onePermissionSaidTwiceIsOneLineAndAccepted() = onEdt {
        val rig = Rig()
        rig.ask(command, permits(mapOf(
            "read" to listOf("/srv/a\nb", "/srv/a\nb"), "write" to listOf("/srv/a\nb"),
            "entries" to listOf(
                mapOf("path" to at("/srv/a\nb"), "access" to "read"),
                mapOf("path" to special("root"), "access" to "read"), mapOf("path" to special("root") - "subpath", "access" to "read"),
            ),
        )))
        assertEquals("Ragon wants to run ls\nMay read: /srv/a\\nb\nthe whole disk\nMay write: /srv/a\\nb", assertAccepts(true, rig, "twice"))
    }

    @Test fun aPlaceOfBlanksIsNotAccepted() = onEdt {
        for (files in listOf(mapOf("read" to listOf(" ")), mapOf("write" to listOf("/srv", "\u00a0"))) +
            listOf(at(" "), glob(" "), special("project_roots", " "), special("project_roots", "")).map { mapOf("entries" to listOf(mapOf("path" to it, "access" to "read"))) }) {
            val rig = Rig()
            rig.ask(command, permits(files))
            assertTrue("additionalPermissions.fileSystem." in assertNoAcceptAnywhere(rig, "$files"))
        }
    }

    @Test fun twoFilesThatWouldReadTheSameAreNotAccepted() = onEdt {
        for ((a, b) in listOf("a\nb.txt" to "a\\nb.txt", "a.txt" to "a.txt ", "\u00e9.txt" to "e\u0301.txt")) {
            for (list in listOf(listOf(change(a, update()), change(b, update())), listOf(change("c.txt", update()), change(a, update("move_path" to b))))) {
                val first = Rig()
                first.changes(list)
                first.ask(fileChange, emptyMap())
                assertTrue("cannot be accepted here: changes" in assertNoAcceptAnywhere(first, "$a $b"))
                val later = Rig()
                later.changes(listOf(change("a.txt", update())))
                later.ask(fileChange, emptyMap())
                later.patched(list)
                assertTrue("cannot be accepted here: changes" in assertNoAcceptAnywhere(later, "$a $b, refreshed"))
            }
        }
    }

    @Test fun aReasonOfBlanksIsOnTheCard() {
        for (method in listOf(command, fileChange)) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update())))
            assertTrue("Reason:  " in ApprovalText.cardLines(rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("reason" to " "))), method)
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
