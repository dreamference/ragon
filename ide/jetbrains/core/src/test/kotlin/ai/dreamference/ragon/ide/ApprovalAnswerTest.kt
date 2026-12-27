package ai.dreamference.ragon.ide

import java.io.File
import javax.swing.SwingUtilities
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertTrue

/** What a card shows and what its buttons send are one value: through the coordinator, the card and the answer it writes. */
class ApprovalAnswerTest {
    private val command = "item/commandExecution/requestApproval"
    private val fileChange = "item/fileChange/requestApproval"
    private val diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"

    /** `roots`: the project's folders. `folder`: where the server said the thread works; null when it never said. */
    private class Rig(vararg roots: String = arrayOf(whole("/work/p")), folder: String? = roots.first()) {
        /** The symbolic links of the disk, and where each leads. */
        var links = emptyMap<String, String>()
        val sent = ArrayList<Pair<Any, Any>>()
        /** Set while nothing can be written to the server. */
        var broken = false
        val events = ArrayList<ApprovalEvent>()
        val ids = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1", "itemId" to "i1", "startedAtMs" to 1)
        val c = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean = !broken && sent.add(id to decision)
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
                override fun notify(event: ApprovalEvent) { events.add(event) }
            },
            object : BufferState { override fun isDirty(fsPath: String) = false },
            { roots.toList() },
            object : FileSystemReader {
                override fun readText(path: String): String? = "a\nb\n"
                override fun realpath(path: String): String? =
                    links.entries.firstOrNull { path == it.key || path.startsWith(it.key + File.separator) }?.let { it.value + path.removePrefix(it.key) } ?: path
                override fun isSymlink(path: String) = path in links
            },
        )
        init { folder?.let(::worksIn) }

        fun ask(method: String, params: Map<String, Any?>): PendingApproval {
            c.handleServerMessage(mapOf("id" to 7, "method" to method, "params" to ids + params))
            return card()
        }

        /** The server says where the thread works. */
        fun worksIn(cwd: String) = c.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "t1", "cwd" to cwd))))

        fun card(): PendingApproval = (c.pendingCommandApprovals() + c.pendingFileApprovals()).single()

        fun item(item: Map<String, Any?>, method: String = "item/started", turn: Any? = "u1") = c.handleServerMessage(
            mapOf("method" to method, "params" to mapOf("threadId" to "t1", "turnId" to turn, "item" to mapOf("id" to "i1") + item)))

        fun ran(text: Any?, turn: Any? = "u1") = item(mapOf("type" to "commandExecution", "status" to "inProgress", "command" to text), turn = turn)
        fun changes(list: Any?, turn: Any? = "u1") = item(mapOf("type" to "fileChange", "status" to "inProgress", "changes" to list), turn = turn)
        fun patched(list: Any?, turn: Any? = "u1") = c.handleServerMessage(mapOf("method" to "item/fileChange/patchUpdated",
            "params" to ids + mapOf("turnId" to turn, "changes" to list)))

        fun answer(card: PendingApproval, decision: String): AnswerResult =
            if (card.kind == ApprovalKind.FILE_CHANGE) c.answerFileChange(card, decision)
            else c.answerCommand(card, decision)
    }

    private val rigIds = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1", "itemId" to "i1")

    private fun onEdt(block: () -> Unit) {
        var failure: Throwable? = null
        SwingUtilities.invokeAndWait { try { block() } catch (t: Throwable) { failure = t } }
        failure?.let { throw it }
    }

    /** Draws the pending request, checks that Accept is on and sends `accept`, or that it is off, sends nothing and only Decline goes. */
    private fun assertAccepts(expected: Boolean, rig: Rig, name: String): String {
        val shown = rig.card()
        val card = ApprovalCard(shown) { rig.answer(shown, it) }
        assertEquals(expected, card.accept.isEnabled, "$name: ${textOf(card)}")
        card.accept.doClick(0)
        if (!expected) {
            assertTrue(rig.answer(shown, "accept") is AnswerResult.Lost, name)
            assertEquals(emptyList(), rig.sent, name)
            card.decline.doClick(0)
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
            val rig = Rig(whole("/"))
            case["ran"]?.let { rig.ran(it) }
            if ("changes" in case) rig.changes(case["changes"])
            rig.ask(case["method"] as String, Json.asObject(case["params"])!!)
            val text = assertAccepts(case["approve"] == true, rig, name)
            val shown = Json.asObject(case["shown"])!!
            val words = listOf(shown["command"], shown["reason"]) + (shown["lines"] as List<*>).map { (it as List<*>)[1] }
            for (word in words) assertTrue(word as String in text, "$name: $word in $text")
            for (line in shown["files"] as List<*>) for (part in operation(line as String)) assertTrue(part in text.lines(), "$name: $part in $text")
            for (field in shown["unshown"] as List<*>) {
                val said = if (field == "files") Messages.text("declineOnly") else field as String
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
        rig.changes(listOf(change("a.txt", mapOf("type" to "add")), change("b.txt", update("move_path" to whole("/work/p/c.txt")))))
        val first = rig.ask(fileChange, emptyMap())
        assertEquals(listOf("Ragon wants to change files", "Create: a.txt", "Move from: b.txt", "Move to: c.txt"), cardLines(first))
        // The same path, another operation: a new card, and the old one answers nothing.
        rig.patched(listOf(change("a.txt", mapOf("type" to "delete")), change("b.txt", update())))
        assertEquals(listOf("Not shown whole, so it cannot be accepted here: changes", "Ragon wants to change files", "Delete: a.txt", "Change: b.txt"), cardLines(rig.card()))
        assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval)
        assertEquals("staleCard", (rig.answer(first, "accept") as AnswerResult.Lost).reason)
        assertAccepts(false, rig, "another list than the one asked about")
    }

    @Test fun aFileNameCannotAddALineOrHideACharacter() {
        val rig = Rig()
        rig.changes(listOf(change("a\nCreate: b\u202e.txt", mapOf("type" to "delete"))))
        assertEquals("Delete: a\\nCreate: b\\u{202e}.txt", cardLines(rig.ask(fileChange, emptyMap())).last())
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
            assertTrue(Messages.text("declineOnly") in text && "a.txt" !in text, "$name: $text")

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
            rig.told(method)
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
            rig.told(method)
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
            val preview = rig.c.preview("t1", "u1", "i1")!!
            assertFalse(preview.acceptOffered, "$params")
            assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Lost, "$params")
            assertEquals(emptyList(), rig.sent, "$params")
            assertTrue(rig.c.answerFromDiff(preview, "decline") is AnswerResult.Won, "$params")
        }
    }

    private val host = mapOf<String, Any?>("host" to "files.example", "protocol" to "https")

    @Test fun aNetworkCardNamesTheCommandThatAsks() = onEdt {
        val rig = Rig()
        rig.ran("curl x")
        rig.ask(command, mapOf("networkApprovalContext" to host))
        assertEquals("Ragon requests network access to files.example (https)\nCommand:\ncurl x", assertAccepts(true, rig, "known command"))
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
            assertTrue("\u27e6$text\u27e7" in cardLines(rig.card()))
            assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval)
            // The panel's own way back: it answers for the card it drew.
            assertEquals("staleCard", (rig.answer(old, "accept") as AnswerResult.Lost).reason)
        }
        assertEquals("staleCard", (rig.answer(bare, "accept") as AnswerResult.Lost).reason)
        assertEquals(emptyList(), rig.sent)
        assertAccepts(false, rig, "another command than the one asked about")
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
            rig.told(method)
            rig.ask(method, mapOf("command" to "ls").filter { method == command } + (field to " "))
            assertTrue(field in assertAccepts(false, rig, field))
        }
    }

    /** No way to accept is left: not the card, not the wider answer, not the diff's button or what sends it. Declining is. */
    private fun assertNoAcceptAnywhere(rig: Rig, name: String): String {
        val shown = rig.card()
        for (decision in listOf("accept", "acceptForSession")) assertTrue(rig.answer(shown, decision) is AnswerResult.Lost, "$name: $decision")
        assertNoAcceptInTheDiff(rig, name)
        return assertAccepts(false, rig, name)
    }

    private fun assertNoAcceptInTheDiff(rig: Rig, name: String) {
        val preview = rig.c.preview("t1", "u1", "i1")
        if (preview != null) assertFalse(preview.acceptOffered, name)
        for (decision in listOf("accept", "acceptForSession")) {
            if (preview != null) assertTrue(rig.c.answerFromDiff(preview, decision) is AnswerResult.Lost, "$name: $decision")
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
            val old = later.c.preview("t1", "u1", "i1")!!
            later.patched(list)
            assertFalse(old.acceptOffered, "$name, a window of the list before")
            assertTrue(later.c.answerFromDiff(old, "accept") is AnswerResult.Lost, name)
            assertNoAcceptInTheDiff(later, "$name, refreshed")
            assertTrue(later.c.answerFromDiff(later.c.preview("t1", "u1", "i1")!!, "decline") is AnswerResult.Won, name)
        }
        // From several files to one: a new window shows all of it.
        val rig = Rig()
        rig.changes(listOf(one, change("b.txt", update())))
        rig.ask(fileChange, emptyMap())
        rig.patched(listOf(one))
        assertFalse(rig.c.preview("t1", "u1", "i1")!!.acceptOffered, "it asked for several")
        rig.c.handleServerMessage(mapOf("id" to 8, "method" to fileChange, "params" to rig.ids))
        val preview = rig.c.preview("t1", "u1", "i1")!!
        assertTrue(preview.acceptOffered)
        assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), rig.sent)
    }

    @Test fun aDiffWindowWithNoAcceptPointsToTheCard() {
        val pointer = "This window does not show the whole request: answer it on its card"
        for ((params, more) in listOf(emptyMap<String, Any?>() to "", mapOf("reason" to "to save") to " · $pointer")) {
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update("move_path" to "b.txt"))))
            rig.ask(fileChange, params)
            val preview = rig.c.preview("t1", "u1", "i1")!!
            assertEquals("Move from: a.txt, Move to: b.txt$more", preview.title((preview.view as ApprovalCoordinator.DiffView.Files).files.single()))
            assertEquals("b.txt$more", preview.title("b.txt"))
            if (more.isNotEmpty()) assertEquals(pointer, ApprovalText.refusal(rig.c.answerFromDiff(preview, "accept") as AnswerResult.Lost))
        }
        // Nothing waits: the window is a plain look at the change.
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update()), change("b.txt", update())))
        val preview = rig.c.preview("t1", "u1", "i1")!!
        assertEquals(listOf("a.txt", "b.txt"), (preview.view as ApprovalCoordinator.DiffView.Files).files.map { preview.title(it) })
    }

    @Test fun aDiffWindowOfARequestThatWasSentAgainHasNoAccept() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update())))
        rig.ask(fileChange, emptyMap())
        val old = rig.c.preview("t1", "u1", "i1")!!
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
            "kind" to "command", "approvalId" to "a1", "environmentId" to "local", "command" to "ls", "cwd" to whole("/work"),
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
        assertEquals("Ragon requests command approval\nls\nMay read: /srv/a\\nb\nthe whole disk\nMay write: /srv/a\\nb", assertAccepts(true, rig, "twice"))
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
            assertTrue("Reason: \\u{20}" in cardLines(rig.ask(method, mapOf("command" to "ls").filter { method == command } + ("reason" to " "))), method)
        }
    }

    @Test fun aDiffNamesTheOperationAndAcceptsWhatItShows() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update("move_path" to "b.txt"))))
        rig.ask(fileChange, mapOf("availableDecisions" to listOf("accept", "decline")))
        val preview = rig.c.preview("t1", "u1", "i1")!!
        assertEquals("Move from: a.txt\nMove to: b.txt", (preview.view as ApprovalCoordinator.DiffView.Files).files.single().operation)
        assertTrue(preview.acceptOffered)
        assertTrue(rig.c.answerFromDiff(preview, "accept") is AnswerResult.Won)
    }

    @Test fun manyCommandsNeverStopApprovalsAndAForgottenOneIsNotShownAsAHost() = onEdt {
        fun long(): Rig = Rig().also { rig ->
            for (n in 0..5000) rig.item(mapOf("type" to "commandExecution", "status" to "inProgress", "id" to "c$n", "command" to "run $n"))
        }
        val plain = long()
        plain.ask(command, mapOf("command" to "ls"))
        assertAccepts(true, plain, "a command of its own")
        val last = long()
        last.ask(command, mapOf("itemId" to "c5000", "networkApprovalContext" to host))
        assertTrue("Command:\nrun 5000" in assertAccepts(true, last, "the newest"))
        val first = long()
        first.ask(command, mapOf("itemId" to "c0", "networkApprovalContext" to host))
        assertAccepts(false, first, "one whose text is no longer held")
        val unknown = long()
        unknown.ask(command, mapOf("itemId" to "network#1", "networkApprovalContext" to host))
        assertAccepts(true, unknown, "a host with no item")
    }

    // ── one id, one request ───────────────────────────────────────────────────────────────────

    @Test fun anyNewerRequestUnderAnIdEndsTheOneBefore() {
        val newer = listOf<Pair<String, Any?>>(
            command to mapOf("turnId" to "u1", "itemId" to "i1", "command" to "rm x"),
            command to mapOf("threadId" to "t1", "turnId" to 7, "itemId" to "i1", "command" to "rm x"),
            command to mapOf("threadId" to "t1", "turnId" to "u1", "command" to "rm x"),
            command to null, command to "rm x",
            fileChange to mapOf("turnId" to "u1", "itemId" to "i1"),
            fileChange to mapOf("threadId" to "t1", "turnId" to "u1", "itemId" to listOf("i1")),
            fileChange to null,
            "item/permissions/requestApproval" to mapOf("threadId" to "t1", "turnId" to "u1", "itemId" to "i1"),
            "item/tool/requestUserInput" to emptyMap<String, Any?>(), "a/newRequest" to null,
        )
        for (first in listOf(command, fileChange)) for ((method, params) in newer) {
            val name = "$first, then $method $params"
            val rig = Rig()
            rig.changes(listOf(change("a.txt", update())))
            rig.ask(first, mapOf("command" to "ls").filter { first == command })
            val old = rig.card()
            val window = rig.c.preview("t1", "u1", "i1")!!
            // Another request, which has nothing to do with it.
            rig.c.handleServerMessage(mapOf("id" to 8, "method" to command, "params" to rig.ids + mapOf("itemId" to "i2", "command" to "pwd")))
            rig.events.clear()
            rig.c.handleServerMessage(mapOf("id" to 7, "method" to method, "params" to params))
            for (decision in listOf("accept", "acceptForSession", "decline", "cancel")) {
                assertTrue(rig.answer(old, decision) is AnswerResult.Lost, "$name: $decision")
                assertTrue(rig.c.answerFromDiff(window, decision) is AnswerResult.Lost, "$name: $decision in the window")
            }
            assertFalse(window.acceptOffered, name)
            assertEquals(emptyList(), rig.sent, name)
            // The panel hears of it, and draws only what still waits.
            assertTrue(rig.events.any { it is ApprovalEvent.Resolved && it.requestId == 7 }, name)
            assertTrue(rig.answer(rig.card(), "accept") is AnswerResult.Won, name)
            assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), rig.sent, name)
        }
    }

    @Test fun theSameRequestSentTwiceIsAnsweredOnlyFromItsOwnWindow() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update())))
        rig.ask(fileChange, emptyMap())
        val old = rig.c.preview("t1", "u1", "i1")!!
        assertTrue(old.acceptOffered)
        val revision = rig.card().revision!!
        rig.ask(fileChange, emptyMap())
        assertFalse(old.acceptOffered)
        for (decision in listOf("accept", "acceptForSession", "decline")) assertTrue(rig.c.answerFromDiff(old, decision) is AnswerResult.Lost, decision)
        // An answer that names the request by its numbers does not say which of the two was looked at.
        ApprovalCoordinator::class.java.methods.filter { it.name == "answerFromDiff" && it.parameterCount == 5 }
            .forEach { it.invoke(rig.c, "t1", "i1", "accept", 7, revision) }
        assertEquals(emptyList(), rig.sent)
        val now = rig.c.preview("t1", "u1", "i1")!!
        assertTrue(now.acceptOffered)
        assertTrue(rig.c.answerFromDiff(now, "accept") is AnswerResult.Won)
        assertTrue(rig.c.answerFromDiff(now, "accept") is AnswerResult.Lost)
        assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), rig.sent)
    }

    @Test fun everyAnswerTakesWhatWasShown() {
        val answers = ApprovalCoordinator::class.java.methods.filter { it.name.startsWith("answer") }
        assertEquals(setOf("answerFileChange", "answerCommand", "answerFromDiff"), answers.map { it.name }.toSet())
        for (answer in answers) {
            val shown = setOf<Class<*>>(PendingApproval::class.java, ApprovalCoordinator.Preview::class.java)
            assertTrue(answer.parameterTypes.any { it in shown }, "$answer")
        }
    }

    // ── one item of one turn ──────────────────────────────────────────────────────────────────

    @Test fun anotherTurnTakesNothingAwayFromACommand() = onEdt {
        val rig = Rig()
        rig.ran("curl x")
        rig.ask(command, mapOf("networkApprovalContext" to host))
        val shown = rig.card()
        rig.ran("curl y", "u2")
        assertEquals(shown, rig.card())
        assertTrue("Command:\ncurl x" in assertAccepts(true, rig, "the command of its own turn"))
        // The other turn has its command, and a turn with none is a host and no more.
        for ((turn, words) in listOf("u2" to "\nCommand:\ncurl y", "u3" to "")) {
            val other = Rig()
            other.ran("curl x")
            other.ran("curl y", "u2")
            other.ask(command, mapOf("turnId" to turn, "networkApprovalContext" to host))
            assertEquals("Ragon requests network access to files.example (https)$words", assertAccepts(true, other, turn))
        }
    }

    @Test fun aCardThatNamedNoCommandNeverBecomesTrueAgain() = onEdt {
        val rig = Rig()
        val bare = rig.ask(command, mapOf("networkApprovalContext" to host))
        rig.ran("curl x")
        rig.ran("curl y", "u2")
        for (decision in listOf("accept", "acceptForSession")) assertTrue(rig.answer(bare, decision) is AnswerResult.Lost, decision)
        val x = rig.card()
        rig.ran("curl z")
        rig.ran("curl x")
        assertTrue(rig.answer(x, "accept") is AnswerResult.Lost, "a card of the command before the last two")
        assertEquals(emptyList(), rig.sent)
        assertAccepts(false, rig, "newest")
    }

    @Test fun aMessageThatDoesNotNameItsItemMakesWhatItMayBeAboutUnreadable() = onEdt {
        fun ids(vararg other: Pair<String, Any?>) = rigIds + other
        for (named in listOf(ids("turnId" to null), ids("threadId" to 7), ids("itemId" to null), ids("turnId" to null, "itemId" to 7))) {
            fun tell(rig: Rig, item: Map<String, Any?>) = rig.c.handleServerMessage(mapOf("method" to "item/started",
                "params" to named - "itemId" + ("item" to item + ("id" to named["itemId"]))))
            val rig = Rig()
            rig.ran("curl x")
            rig.ask(command, mapOf("networkApprovalContext" to host))
            tell(rig, mapOf("type" to "commandExecution", "command" to "curl y"))
            assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval, "$named")
            assertTrue("curl" !in assertAccepts(false, rig, "$named"), "$named")
            // An item that comes later may be the one that was meant, until a message names it.
            val later = Rig()
            tell(later, mapOf("type" to "commandExecution", "command" to "curl y"))
            later.ask(command, mapOf("networkApprovalContext" to host))
            assertTrue(later.answer(later.card(), "accept") is AnswerResult.Lost, "$named, later")
            val own = Rig()
            tell(own, mapOf("type" to "commandExecution", "command" to "ls", "status" to "completed"))
            own.ask(command, mapOf("command" to "ls"))
            assertAccepts(false, own, "$named, a command of its own whose item may have ended")
            later.ran("curl z")
            assertAccepts(false, later, "$named, named after the question")
            val named2 = Rig()
            tell(named2, mapOf("type" to "commandExecution", "command" to "curl y"))
            named2.ran("curl z")
            named2.ask(command, mapOf("networkApprovalContext" to host))
            assertTrue("curl z" in assertAccepts(true, named2, "$named, named again"))
            for (tellFiles in listOf<(Rig) -> Unit>(
                { tell(it, mapOf("type" to "fileChange", "changes" to listOf(change("b.txt", update())))) },
                { it.c.handleServerMessage(mapOf("method" to "item/fileChange/patchUpdated", "params" to named + ("changes" to listOf(change("b.txt", update()))))) },
            )) {
                val files = Rig()
                files.changes(listOf(change("a.txt", update())))
                files.ask(fileChange, emptyMap())
                tellFiles(files)
                assertAccepts(false, files, "$named, files")
            }
        }
    }

    @Test fun oneItemOfTwoTurnsIsTwoFileRequests() = onEdt {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update())))
        rig.ask(fileChange, emptyMap())
        val first = rig.card()
        val window = rig.c.preview("t1", "u1", "i1")!!
        rig.changes(listOf(change("b.txt", update())), "u2")
        assertEquals(first, rig.card())
        assertTrue(window.acceptOffered)
        rig.c.handleServerMessage(mapOf("id" to 8, "method" to fileChange, "params" to rig.ids + ("turnId" to "u2")))
        assertEquals(listOf(listOf("a.txt"), listOf("b.txt")), rig.c.pendingFileApprovals().map { it.files })
        val second = rig.c.preview("t1", "u2", "i1")!!
        assertEquals(listOf("b.txt"), (second.view as ApprovalCoordinator.DiffView.Files).files.map { it.displayPath })
        assertTrue(rig.c.answerFromDiff(second, "accept") is AnswerResult.Won)
        assertTrue(rig.c.answerFromDiff(window, "accept") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(8 to "accept", 7 to "accept"), rig.sent)
    }

    @Test fun aForgottenTurnOfAnItemIsNotShownAsAHost() = onEdt {
        for ((turn, expected) in listOf("n0" to false, "n5000" to true, "other" to true)) {
            val rig = Rig()
            for (n in 0..5000) rig.ran("run $n", "n$n")
            rig.ask(command, mapOf("turnId" to turn, "networkApprovalContext" to host))
            assertAccepts(expected, rig, turn)
        }
    }

    // ── whose words they are ──────────────────────────────────────────────────────────────────

    @Test fun aCommandCannotWriteALineOfTheCard() = onEdt {
        val forged = listOf("Working directory: /safe", "\u2022 Reason: looks fine", "May read: /safe")
        for (network in listOf(false, true)) {
            val text = (listOf("rm -r x") + forged).joinToString("\n")
            val rig = Rig()
            if (network) rig.ran(text)
            rig.ask(command, mapOf("cwd" to "/real", "reason" to "to clean") + if (network) mapOf("networkApprovalContext" to host) else mapOf("command" to text))
            val card = ApprovalCard(rig.card()) {}
            val frame = areasOf(card).single(::isCommand)
            assertEquals(text, frame.text)
            assertTrue(frame.border.getBorderInsets(frame).top > 0 && frame.border.isBorderOpaque.not(), "the command has a frame")
            val own = areasOf(card).filterNot(::isCommand).map { it.text }
            assertTrue("Working directory: /real" in own && "Reason: to clean" in own, "$own")
            assertEquals(emptyList(), own.filter { line -> forged.any { it in line } || '\n' in line }, "$own")
            assertAccepts(true, rig, "network $network")
        }
    }

    @Test fun aLineThatWrapsStaysBehindTheMarkOfItsOwn() = onEdt {
        val rig = Rig()
        rig.ask(command, mapOf("command" to "ls", "cwd" to "/real", "reason" to "fine" + " ".repeat(200) + "Working directory: /safe"))
        val card = ApprovalCard(rig.card()) {}
        card.setSize(260, 800)
        card.fit(260, 800)
        repeat(2) { lay(card) }
        val marks = marksOf(card)
        val own = areasOf(card).filterNot(::isCommand)
        assertEquals(own.size, marks.size)
        for ((area, mark) in own.zip(marks)) {
            assertEquals(area.y, mark.y, area.text)
            assertTrue(mark.width > 0 && area.x >= mark.x + mark.width && area.height >= mark.height, area.text)
        }
        assertTrue(own.single { "Reason" in it.text }.height > own.single { "/real" in it.text }.height, "the reason wraps")
        val frame = areasOf(card).single(::isCommand)
        assertTrue(own.none { it.bounds.intersects(frame.bounds) })
    }

    @Test fun whatIsWrittenOutCanBeToldFromTheSameLettersInTheCommand() = onEdt {
        val shown = listOf("ls \u202e", "ls \\u{202e}", "ls \\u{5c}u{202e}", "ls \\\\u{202e}", "ls \r", "ls \\u{d}", "ls \n", "ls \\n").map { text ->
            val rig = Rig()
            rig.ask(command, mapOf("command" to text))
            val card = ApprovalCard(rig.card()) {}
            val read = Regex("\\\\u\\{([0-9a-f]+)\\}").replace(areasOf(card).single(::isCommand).text) { it.groupValues[1].toInt(16).toChar().toString() }
            assertEquals(text, read)
            assertAccepts(true, rig, text)
        }
        assertEquals(shown.size, shown.toSet().size)
    }

    @Test fun aPlaceOfAPermissionStaysInItsOwnLine() = onEdt {
        val rig = Rig()
        rig.ask(command, permits(mapOf("read" to listOf("/a", "Reason: fine"))))
        val card = ApprovalCard(rig.card()) {}
        val own = areasOf(card).filterNot(::isCommand).map { it.text }
        assertEquals(listOf("Ragon requests command approval", "May read: /a\nReason: fine"), own)
        assertEquals(own.size, marksOf(card).size)
    }

    @Test fun aProtocolCannotAddALine() = onEdt {
        val rig = Rig()
        rig.ask(command, mapOf("networkApprovalContext" to host + ("protocol" to "https)\nReason: fine")))
        val lines = cardLines(rig.card())
        assertTrue(lines.none { it.startsWith("Reason: ") }, "$lines")
        assertAccepts(false, rig, "protocol")
    }

    // ── what was shown is what is answered ────────────────────────────────────────────────────

    /** A change shown in one state of the disk and the thread; `move` makes it another file, though nothing of the request changed. */
    private class Shown(val name: String, val kind: Map<String, Any?>, val move: Rig.() -> Unit, val path: String = "a.txt")

    private val shownThenMoved get() = listOf(
        Shown("the file", update(), { worksIn(whole("/work/p/two")) }),
        Shown("only the target of a move", update("move_path" to "b.txt"), { worksIn(whole("/work/p/two")) }, whole("/work/p/one/a.txt")),
        Shown("only the file that moves", update("move_path" to whole("/work/p/b.txt")), { worksIn(whole("/work/p/two")) }),
        Shown("out of the project", update(), { links = mapOf(whole("/work/p/one") to "/etc") }),
        Shown("a folder that became a link", update(), { links = mapOf(whole("/work/p/one") to whole("/work/p/two")) }),
        Shown("the target's folder became a link", update("move_path" to "new/b.txt"), { links = mapOf(whole("/work/p/one/new") to whole("/work/p/two")) }),
    )

    private fun shown(case: Shown) = Rig().apply {
        worksIn(whole("/work/p/one"))
        changes(listOf(change(case.path, case.kind)))
        ask(fileChange, emptyMap())
    }

    @Test fun aWindowAnswersOnlyForTheFilesItShowed() {
        for (case in shownThenMoved) {
            val rig = shown(case)
            val old = rig.c.preview("t1", "u1", "i1")!!
            assertTrue(old.acceptOffered, case.name)
            case.move(rig)
            assertFalse(old.acceptOffered, case.name)
            for (decision in listOf("accept", "acceptForSession", "decline")) {
                assertEquals("staleDiff", (rig.c.answerFromDiff(old, decision) as AnswerResult.Lost).reason, "${case.name}: $decision")
            }
            assertEquals(emptyList(), rig.sent, case.name)
        }
    }

    @Test fun aWindowOpenedAfterTheMoveAcceptsAndTheOldOneIsGoodAgainWhenItsFilesAreBack() {
        val rig = shown(shownThenMoved.first())
        val old = rig.c.preview("t1", "u1", "i1")!!
        rig.worksIn(whole("/work/p/one"))
        assertTrue(old.acceptOffered, "the same folder said again")
        rig.worksIn(whole("/work/p/two"))
        val now = rig.c.preview("t1", "u1", "i1")!!
        assertEquals("Change: two/a.txt", (now.view as ApprovalCoordinator.DiffView.Files).files.single().operation)
        assertTrue(now.acceptOffered)
        assertFalse(old.acceptOffered)
        rig.worksIn(whole("/work/p/one"))
        assertFalse(now.acceptOffered)
        assertTrue(old.acceptOffered)
        assertTrue(rig.c.answerFromDiff(old, "accept") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), rig.sent)
    }

    @Test fun aCardAcceptsOnlyTheFilesItShowedAndIsShownAgainWhenTheyMove() = onEdt {
        for (case in shownThenMoved) {
            val rig = shown(case)
            val old = rig.card()
            assertFalse(old.acceptDisabled, case.name)
            case.move(rig)
            for (decision in listOf("accept", "acceptForSession")) assertTrue(rig.answer(old, decision) is AnswerResult.Lost, "${case.name}: $decision")
            assertEquals(emptyList(), rig.sent, case.name)
            assertEquals(rig.card(), (rig.events.last() as ApprovalEvent.Updated).approval, case.name)
        }
        val rig = shown(shownThenMoved.first())
        rig.worksIn(whole("/work/p/two"))
        assertEquals("Change: two/a.txt", cardLines((rig.events.last() as ApprovalEvent.Updated).approval).last())
        assertAccepts(true, rig, "the new card")
    }

    /** Two folders of a project can hold a file of the same name: the card reads the same, the file is another. */
    @Test fun aCardOfTheSameNameInAnotherFolderOfTheProjectIsNotTheSameCard() {
        val rig = Rig(whole("/work/p"), whole("/work/q"))
        rig.worksIn(whole("/work/p"))
        rig.changes(listOf(change("a.txt", update())))
        val old = rig.ask(fileChange, emptyMap())
        rig.worksIn(whole("/work/q"))
        assertEquals(cardLines(old), cardLines(rig.card()))
        assertEquals("staleCard", (rig.answer(old, "accept") as AnswerResult.Lost).reason)
        assertTrue(rig.answer(rig.card(), "accept") is AnswerResult.Won)
    }

    // ── every fact an approval depends on ─────────────────────────────────────────────────────

    /** What the server says before a file request comes and after it, and whether Accept may still be given. */
    private class Told(val name: String, val ok: Boolean, val before: Rig.() -> Unit, val news: Rig.() -> Unit = {}, val folder: String? = whole("/work/p"))

    /** The case at the card and the window that were there before the news, at the card as it is now, and at a window opened now. */
    private fun holds(case: Told) {
        fun rig() = Rig(folder = case.folder).apply { case.before(this); ask(fileChange, emptyMap()) }
        if (!case.ok) rig().let { rig ->
            val card = rig.card()
            val window = rig.c.preview("t1", "u1", "i1")
            case.news(rig)
            assertFalse(window?.acceptOffered ?: false, case.name)
            for (decision in listOf("accept", "acceptForSession")) {
                assertTrue(rig.answer(card, decision) is AnswerResult.Lost, "${case.name}: $decision, card shown before")
                window?.let { assertTrue(rig.c.answerFromDiff(it, decision) is AnswerResult.Lost, "${case.name}: $decision, window opened before") }
            }
            assertEquals(emptyList(), rig.sent, case.name)
        }
        rig().let { case.news(it); assertAccepts(case.ok, it, case.name) }
        rig().let { rig ->
            case.news(rig)
            val window = rig.c.preview("t1", "u1", "i1")
            assertEquals(case.ok, window?.acceptOffered ?: false, "${case.name}: window opened now")
            window?.let { assertEquals(case.ok, rig.c.answerFromDiff(it, "accept") is AnswerResult.Won, "${case.name}: window opened now") }
            if (!case.ok) {
                assertEquals(emptyList(), rig.sent, case.name)
                assertTrue(rig.answer(rig.card(), "decline") is AnswerResult.Won, "${case.name}: Decline")
            }
            assertEquals(listOf<Pair<Any, Any>>(7 to if (case.ok) "accept" else "decline"), rig.sent, case.name)
        }
    }

    private val one get() = listOf(change("a.txt", update()))
    /** The item is one of the kind this request is about. */
    private fun Rig.told(method: String) = if (method == command) ran("ls") else changes(one)
    private fun Rig.stated(vararg status: Pair<String, Any?>) = item(mapOf("type" to "fileChange", "changes" to one) + status)
    private fun Rig.says(method: String, vararg params: Pair<String, Any?>) = c.handleServerMessage(mapOf("method" to method, "params" to mapOf(*params)))

    /** The two messages that say where a thread works. */
    private val folderNews = listOf<Pair<String, Rig.(Any?, Map<String, Any?>) -> Unit>>(
        "thread/started" to { thread, cwd -> says("thread/started", "thread" to mapOf("id" to thread) + cwd) },
        "thread/settings/updated" to { thread, cwd -> says("thread/settings/updated", "threadId" to thread, "threadSettings" to cwd) },
    )

    /** Folders in which a relative path of a change has no meaning here. */
    private val noFolder = listOf(whole("/elsewhere"), whole("/work"), "one", "", whole("/work/p/\u0000"), 7, listOf(whole("/work/p")), null).map { mapOf("cwd" to it) } + emptyMap()

    @Test fun aRelativePathNeedsAFolderThatIsTheProjects() = onEdt {
        val lists = mapOf(
            "the file" to one,
            "only the target of a move" to listOf(change(whole("/work/p/a.txt"), update("move_path" to "b.txt"))),
            "only the file that moves" to listOf(change("a.txt", update("move_path" to whole("/work/p/b.txt")))),
        )
        for ((method, tell) in folderNews) for ((which, list) in lists) {
            for (cwd in noFolder) {
                val name = "$method, $which, ${Json.stringify(cwd)}"
                holds(Told(name, false, { changes(list); worksIn(whole("/work/p")) }, { tell("t1", cwd) }))
                holds(Told("$name, before the question", false, { worksIn(whole("/work/p")); tell("t1", cwd); changes(list) }))
                holds(Told("$name, never another", false, { tell("t1", cwd); changes(list) }, folder = null))
                holds(Told("$name, then a folder of the project", true, { changes(list); worksIn(whole("/work/p")) }, { tell("t1", cwd); tell("t1", mapOf("cwd" to whole("/work/p"))) }))
                // Whose folder it is is not said: it may be this thread's.
                holds(Told("$name, thread not named", false, { changes(list); worksIn(whole("/work/p")) }, { tell(7, cwd) }))
                holds(Told("$name, thread not named, no folder before", false, { changes(list) }, { tell(null, cwd) }, folder = null))
                holds(Told("$name, of another thread", true, { changes(list); worksIn(whole("/work/p")) }, { tell("t2", cwd) }))
            }
            holds(Told("$method, $which, a folder of the project", true, { changes(list) }, { tell("t1", mapOf("cwd" to whole("/work/p/sub"))) }))
            // The folder of the project is not taken for one that nobody named.
            holds(Told("$which, no folder was ever named", false, { changes(list) }, folder = null))
            holds(Told("$method, $which, only the folder of another thread", false, { changes(list) }, { tell("t2", mapOf("cwd" to whole("/work/p"))) }, null))
            holds(Told("$method, $which, named before the question", true, { changes(list); tell("t1", mapOf("cwd" to whole("/work/p"))) }, folder = null))
            // What was not known when it was asked is not known to it later.
            holds(Told("$method, $which, named after the question", false, { changes(list) }, { tell("t1", mapOf("cwd" to whole("/work/p"))) }, null))
        }
        val whole = listOf(change(whole("/work/p/a.txt"), update("move_path" to whole("/work/p/b.txt"))))
        holds(Told("whole paths, no folder was ever named", true, { changes(whole) }, folder = null))
        for ((method, tell) in folderNews) for (cwd in noFolder) {
            holds(Told("$method, whole paths, ${Json.stringify(cwd)}", true,
                { changes(whole) }, { tell("t1", cwd) }))
        }
    }

    /** The folder of the thread's settings is the folder its files are in, like the one it started with. */
    @Test fun aFolderOfTheThreadsSettingsMakesANewCard() = onEdt {
        val rig = Rig()
        rig.worksIn(whole("/work/p/one"))
        rig.changes(one)
        val old = rig.ask(fileChange, emptyMap())
        rig.says("thread/settings/updated", "threadId" to "t1", "threadSettings" to mapOf("cwd" to whole("/work/p/two")))
        assertEquals("Change: two/a.txt", cardLines((rig.events.last() as ApprovalEvent.Updated).approval).last())
        assertEquals("staleCard", (rig.answer(old, "accept") as AnswerResult.Lost).reason)
        assertAccepts(true, rig, "the new card")
    }

    @Test fun onlyAChangeThatIsInProgressIsAccepted() = onEdt {
        val states = listOf("completed", "failed", "declined", "applied", "InProgress", " inProgress", "", 7, null).map { arrayOf<Pair<String, Any?>>("status" to it) } + arrayOf(emptyArray())
        for (state in states) {
            val name = "state ${Json.stringify(state.toMap())}"
            holds(Told("$name after the question", false, { changes(one) }, { stated(*state) }))
            holds(Told("$name before the question", false, { stated(*state) }))
            // What was withdrawn is not given back by a later word.
            holds(Told("$name, then in progress", false, { changes(one) }, { stated(*state); changes(one) }))
            holds(Told("$name of another turn", true, { changes(one) }, { item(mapOf("type" to "fileChange", "changes" to one) + state, turn = "u2") }))
        }
        for (ended in listOf("completed", "failed", "declined")) {
            holds(Told("$ended does not begin again", false, { stated("status" to ended); changes(one) }))
        }
        holds(Told("a patch says no state", false, { patched(one) }))
        holds(Told("a patch, then the item", true, { patched(one); changes(one) }))
        holds(Told("in progress, said again", true, { changes(one) }, { changes(one); patched(one) }))
        val rig = Rig()
        rig.stated("status" to "applied")
        rig.ask(fileChange, emptyMap())
        assertTrue("status" in assertAccepts(false, rig, "the card says what it cannot show"))
    }

    /** The item of a command has the same states. The server tells it before it asks, also where the request has the command itself. */
    @Test fun onlyACommandThatIsInProgressIsAccepted() = onEdt {
        val asks = listOf("a host" to mapOf("networkApprovalContext" to host), "a command" to mapOf("command" to "ls"))
        fun check(name: String, ok: Boolean, params: Map<String, Any?>, before: Rig.() -> Unit, news: Rig.() -> Unit = {}) {
            fun rig() = Rig().apply { before(); ask(command, params) }
            if (!ok) rig().let { rig ->
                val old = rig.card()
                news(rig)
                for (decision in listOf("accept", "acceptForSession")) assertTrue(rig.answer(old, decision) is AnswerResult.Lost, "$name: $decision, card shown before")
                assertEquals(emptyList(), rig.sent, name)
            }
            rig().let { news(it); assertAccepts(ok, it, name) }
        }
        for ((what, params) in asks) {
            fun Rig.state(vararg status: Pair<String, Any?>) = item(mapOf("type" to "commandExecution", "command" to "ls") + status)
            val states = listOf("completed", "failed", "declined", "running", "", 7, null).map { arrayOf<Pair<String, Any?>>("status" to it) } + arrayOf(emptyArray())
            for (state in states) {
                val name = "$what, state ${Json.stringify(state.toMap())}"
                check("$name after the question", false, params, { ran("ls") }, { state(*state) })
                check("$name before the question", false, params, { state(*state) })
                check("$name, then in progress", false, params, { ran("ls") }, { state(*state); ran("ls") })
                check("$name of another turn", true, params, { ran("ls") }, { item(mapOf("type" to "commandExecution", "command" to "ls") + state, turn = "u2") })
            }
            check("$what, ended does not begin again", false, params, { state("status" to "completed"); ran("ls") })
            check("$what, said again", true, params, { ran("ls") }, { ran("ls") })
            check("$what, of no item that was told", true, params, {})
            check("$what, another kind", false, params, { ran("ls") }, { item(mapOf("type" to "agentMessage")) })
        }
        check("the item is told after the question", true, mapOf("command" to "ls"), {}, { ran("ls") })
    }

    @Test fun anItemThatIsSomethingElseIsNotAccepted() = onEdt {
        val others = listOf<Pair<String, Rig.() -> Unit>>(
            "a message" to { item(mapOf("type" to "agentMessage", "text" to "x")) },
            "a kind that is not known" to { item(mapOf("type" to "filechange")) },
            "a kind that is no text" to { item(mapOf("type" to 7)) },
            "no kind" to { item(emptyMap()) },
            "no item" to { says("item/started", "threadId" to "t1", "turnId" to "u1") },
            "an item that is no object" to { says("item/completed", "threadId" to "t1", "turnId" to "u1", "item" to "i1") },
            "no kind and no id" to { item(mapOf("id" to null)) },
        )
        for ((name, tell) in others) {
            holds(Told("$name after the question", false, { changes(one) }, tell))
            holds(Told("$name before the question", false, { changes(one); tell() }))
            holds(Told("$name, then a change again", false, { changes(one) }, { tell(); changes(one) }))
            for (before in listOf(true, false)) {
                val rig = Rig()
                rig.ran("curl x")
                if (before) tell(rig)
                rig.ask(command, mapOf("networkApprovalContext" to host))
                if (!before) tell(rig)
                assertTrue("curl" !in assertAccepts(false, rig, "$name, a command, before: $before"))
            }
        }
        holds(Told("another item", true, { changes(one) }, { item(mapOf("type" to "agentMessage", "id" to "i2")) }))
        val rig = Rig()
        rig.ran("curl x")
        rig.ask(command, mapOf("networkApprovalContext" to host))
        rig.item(mapOf("type" to "agentMessage", "id" to "i2"))
        assertTrue("curl x" in assertAccepts(true, rig, "a command, another item"))
    }

    /** What is carried out was fixed when it was asked: later news can take Accept away and never give it. */
    @Test fun newsThatSaysOtherwiseTakesAcceptAwayForGood() = onEdt {
        val two = listOf(change("b.txt", update()))
        holds(Told("another list", false, { changes(one) }, { patched(two) }))
        holds(Told("another text", false, { changes(one) }, { patched(listOf(change("a.txt", update()) + ("diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+C\n"))) }))
        holds(Told("another list and back", false, { changes(one) }, { patched(two); patched(one) }))
        holds(Told("a list that comes after the question", false, {}, { changes(one) }))
        holds(Told("the list, said again", true, { changes(one) }, { patched(one); changes(one) }))
        holds(Told("the same request again after the news", false, { changes(one) }, { patched(two); ask(fileChange, emptyMap()) }))
        holds(Told("the same request again", true, { changes(one) }, { ask(fileChange, emptyMap()) }))
        val rig = Rig()
        rig.changes(one)
        rig.ask(fileChange, emptyMap())
        rig.patched(two)
        rig.c.handleServerMessage(mapOf("id" to 8, "method" to fileChange, "params" to rig.ids))
        assertTrue(rig.answer(rig.card(), "accept") is AnswerResult.Won, "a question about the list as it is now")
        assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), rig.sent)
        for (news in listOf(listOf("curl y"), listOf("curl y", "curl x"))) {
            val net = Rig()
            net.ran("curl x")
            net.ask(command, mapOf("networkApprovalContext" to host))
            val old = net.card()
            news.forEach { net.ran(it) }
            assertTrue(net.answer(old, "accept") is AnswerResult.Lost, "$news")
            assertAccepts(false, net, "$news")
        }
    }

    /** The server drops what a turn asked when the turn ends or another begins, and does not say so. */
    @Test fun aRequestEndsWithItsTurn() = onEdt {
        fun turn(method: String, thread: Any?, turn: Any?): Rig.() -> Unit = { says(method, "threadId" to thread, "turn" to turn) }
        fun id(id: Any?) = mapOf("id" to id, "items" to emptyList<Any>())
        val ends = listOf(
            turn("turn/completed", "t1", id("u1")), turn("turn/started", "t1", id("u2")), turn("turn/completed", "t1", id(null)),
            turn("turn/completed", "t1", null), turn("turn/completed", null, id("u1")), turn("turn/started", 7, id("u2")),
        )
        val goesOn = listOf(turn("turn/completed", "t1", id("u0")), turn("turn/started", "t1", id("u1")), turn("turn/completed", "t2", id("u1")), turn("turn/started", "t2", id("u2")))
        for ((expected, news) in ends.map { false to it } + goesOn.map { true to it }) for (kind in listOf(fileChange, command)) {
            val name = "$kind, ${ends.indexOf(news)} ${goesOn.indexOf(news)}"
            val rig = Rig()
            rig.told(kind)
            val card = rig.ask(kind, if (kind == command) mapOf("command" to "ls") else emptyMap())
            val window = rig.c.preview("t1", "u1", "i1")
            assertEquals(kind == fileChange, window?.acceptOffered ?: false, name)
            news(rig)
            if (expected) { assertAccepts(true, rig, name); continue }
            assertFalse(window?.acceptOffered ?: false, name)
            assertTrue(rig.answer(card, "accept") is AnswerResult.Lost, name)
            window?.let { assertTrue(rig.c.answerFromDiff(it, "accept") is AnswerResult.Lost, name) }
            assertEquals(emptyList(), rig.sent, name)
            assertEquals(emptyList(), rig.c.pendingFileApprovals() + rig.c.pendingCommandApprovals(), name)
            assertTrue(rig.events.last().let { it is ApprovalEvent.Resolved && it.requestId == 7 && it.decision == null }, name)
        }
    }

    /** The server keeps one waiting question for each call of a turn: an answer to the older one would reach the newer. */
    @Test fun aNewerRequestAboutTheSameCallEndsTheOlder() = onEdt {
        // `first`, `second`: the requests; the item is what the first is about. `accepts`: whether the second can be accepted.
        class Pair2(val name: String, val first: Pair<String, Map<String, Any?>>, val second: Pair<String, Map<String, Any?>>, val ends: Boolean,
                    val accepts: Boolean = first.first == second.first)
        val ls = mapOf("command" to "ls")
        for (case in listOf(
            Pair2("two changes", fileChange to emptyMap(), fileChange to mapOf("reason" to "again"), true),
            Pair2("a change, then a command", fileChange to emptyMap(), command to ls, true),
            Pair2("a command, then a change", command to ls, fileChange to emptyMap(), true),
            Pair2("two commands", command to ls, command to mapOf("command" to "rm x"), true),
            Pair2("one call by its own name", command to ls + ("approvalId" to "c1"), command to ls + ("approvalId" to "c1"), true),
            Pair2("two calls of one item", command to ls + ("approvalId" to "c1"), command to ls + ("approvalId" to "c2"), false),
            Pair2("two items", command to ls, command to ls + ("itemId" to "i2"), false),
            Pair2("two turns", command to ls, command to ls + ("turnId" to "u2"), false),
        )) {
            val rig = Rig()
            rig.told(case.first.first)
            val old = rig.ask(case.first.first, case.first.second)
            rig.c.handleServerMessage(mapOf("id" to 8, "method" to case.second.first, "params" to rig.ids + case.second.second))
            val waiting = (rig.c.pendingFileApprovals() + rig.c.pendingCommandApprovals()).associateBy { it.requestId }
            assertEquals(if (case.ends) setOf<Any>(8) else setOf<Any>(7, 8), waiting.keys, case.name)
            assertEquals(case.ends, rig.events.any { it is ApprovalEvent.Resolved && it.requestId == 7 }, case.name)
            assertEquals(!case.ends, rig.answer(old, "accept") is AnswerResult.Won, case.name)
            // A command request about an item that is a change, or the other way round, ends the older one too, and nobody can accept it.
            val decision = if (case.accepts) "accept" else "decline"
            if (!case.accepts) for (approving in listOf("accept", "acceptForSession")) {
                assertTrue(rig.answer(waiting.getValue(8), approving) is AnswerResult.Lost, "${case.name}: $approving")
            }
            assertTrue(rig.answer(waiting.getValue(8), decision) is AnswerResult.Won, case.name)
            assertEquals(if (case.ends) listOf<Pair<Any, Any>>(8 to decision) else listOf(7 to "accept", 8 to decision), rig.sent, case.name)
        }
    }

    /** Whatever was said of an item first counts, also where nothing of it is kept to show. */
    @Test fun anItemFirstSeenAsSomethingElseTakesNoCommandAndNoChange() = onEdt {
        val kinds = listOf<Pair<String, Rig.() -> Unit>>(
            "a change" to { changes(one) }, "a patch" to { patched(one) }, "a command" to { ran("ls") }, "a message" to { item(mapOf("type" to "agentMessage")) },
            "a kind that is not known" to { item(mapOf("type" to "a/new")) }, "a kind that is no text" to { item(mapOf("type" to 7)) },
            "a message whose turn is not named" to { item(mapOf("type" to "agentMessage"), turn = null) },
        )
        val asks = listOf(Triple("a command", command, mapOf("command" to "ls")), Triple("a host", command, mapOf("networkApprovalContext" to host)),
            Triple("a change", fileChange, emptyMap<String, Any?>()))
        for ((name, tell) in kinds) for ((what, method, params) in asks) {
            if (name in (if (method == command) setOf("a command") else setOf("a change", "a patch"))) continue
            fun rig(tell: Rig.() -> Unit) = Rig().apply(tell)
            val told: Rig.() -> Unit = { told(method) }
            val again: Rig.() -> Unit = { ask(method, params) }
            for ((order, rig) in listOf(
                "before" to rig { tell(); again() }, "before, then its own kind" to rig { tell(); told(); again() },
                "after its own kind" to rig { told(); tell(); again() }, "during" to rig { again(); tell() },
                "during, its own kind before" to rig { told(); again(); tell() }, "before, its own kind during" to rig { tell(); again(); told() },
                "during, and asked again" to rig { told(); again(); tell(); again() },
            )) assertNoAcceptAnywhere(rig, "$what, $name $order")
        }
        for ((what, method, params) in asks) {
            val rig = Rig()
            rig.told(method)
            rig.item(mapOf("type" to "agentMessage", "id" to "i2"))
            rig.item(mapOf("type" to "agentMessage"), turn = "u2")
            rig.ask(method, params)
            assertAccepts(true, rig, "$what, another item and another turn are something else")
        }
    }

    /** News that is about the command of a waiting card reaches the panel, whichever message it comes in. */
    @Test fun aPatchOfACommandIsShownOnItsCard() {
        val rig = Rig()
        rig.ask(command, mapOf("command" to "ls"))
        rig.patched(one)
        val shown = (rig.events.last() as ApprovalEvent.Updated).approval
        assertEquals(rig.card(), shown)
        assertTrue(shown.acceptDisabled)
    }

    /** A request sent again asks what it asked the first time, also when nothing was known then. */
    @Test fun aRequestSentAgainIsJudgedByWhatWasKnownFirst() = onEdt {
        val net = mapOf("networkApprovalContext" to host)
        holds(Told("a change told between the two", false, {}, { changes(one); ask(fileChange, emptyMap()) }))
        holds(Told("and asked a third time", false, {}, { changes(one); repeat(2) { ask(fileChange, emptyMap()) } }))
        holds(Told("a state told between the two", false, { patched(one) }, { changes(one); ask(fileChange, emptyMap()) }))
        holds(Told("a folder told between the two", false, { changes(one); worksIn(whole("/elsewhere")) }, { worksIn(whole("/work/p")); ask(fileChange, emptyMap()) }))
        holds(Told("a folder told after it", false, { changes(one); worksIn(whole("/elsewhere")) }, { worksIn(whole("/work/p")) }))
        for ((name, news) in listOf<Pair<String, Rig.() -> Unit>>(
            "a command told between the two" to { ran("curl x"); ask(command, net) },
            "another request between the two" to { ran("curl x"); ask(command, mapOf("command" to "ls")); ask(command, net) },
        )) {
            val rig = Rig()
            rig.ask(command, net)
            news(rig)
            assertNoAcceptAnywhere(rig, name)
        }
        // One field is enough to make it another request, and one number names one request.
        for (other in listOf(mapOf("reason" to "again"), mapOf("startedAtMs" to 2))) {
            holds(Told("$other, nothing known at first", false, {}, { changes(one); ask(fileChange, other) }))
            holds(Told("$other, and back", false, { changes(one) }, { ask(fileChange, other); ask(fileChange, emptyMap()) }))
        }
        holds(Told("a request that could not be read had the number", false,
            { changes(one); c.handleServerMessage(mapOf("id" to 7, "method" to fileChange, "params" to null)) }))
        // What waits no more does not wait again.
        for ((name, ends) in listOf<Pair<String, Rig.() -> Unit>>(
            "resolved" to { says("serverRequest/resolved", "requestId" to 7) },
            "the end of its turn" to { says("turn/completed", "threadId" to "t1", "turn" to mapOf("id" to "u1")) },
            "answered" to { c.answerFileChange(card(), "decline"); sent.clear() },
            "a newer one about the call" to { c.handleServerMessage(mapOf("id" to 8, "method" to fileChange, "params" to ids)) },
        )) holds(Told("$name, then sent again", false, { changes(one) }, { ends(); ask(fileChange, emptyMap()) }))
        // The same question with a number of its own is about what is known now.
        for ((method, params) in listOf(fileChange to emptyMap(), command to net, command to mapOf("command" to "ls"))) {
            val rig = Rig()
            rig.ask(method, params)
            rig.told(method)
            rig.ask(method, params)
            rig.c.handleServerMessage(mapOf("id" to 8, "method" to method, "params" to rig.ids + params))
            assertTrue(rig.answer(rig.card(), "accept") is AnswerResult.Won, "a new number: $method $params")
            assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), rig.sent)
        }
    }

    @Test fun anAnswerThatWasNotWrittenCanBeGivenAgain() {
        for (kind in listOf(fileChange, command)) {
            val rig = Rig()
            rig.told(kind)
            val card = rig.ask(kind, if (kind == command) mapOf("command" to "ls") else emptyMap())
            rig.broken = true
            assertEquals("sendFailed", (rig.answer(card, "accept") as AnswerResult.Lost).reason)
            rig.broken = false
            assertTrue(rig.answer(rig.card(), "accept") is AnswerResult.Won, kind)
            assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), rig.sent, kind)
        }
    }

    /** What an item was said to be may be forgotten only together with every approval that would need it. */
    @Test fun afterTooManyItemsAnUnknownOneTakesNoCommand() = onEdt {
        fun full() = Rig().also { rig ->
            rig.ran("ls")
            for (n in 0..65536) rig.item(mapOf("type" to "agentMessage", "id" to "m$n"))
        }
        val known = full()
        known.ask(command, mapOf("command" to "ls"))
        assertAccepts(true, known, "an item that is known")
        // It may have been about the known one, and there is no room to keep that.
        val unnamed = full()
        unnamed.item(mapOf("type" to "agentMessage"), turn = null)
        unnamed.ask(command, mapOf("command" to "ls"))
        assertAccepts(false, unnamed, "a message that could be about any item")
        for (params in listOf(mapOf("command" to "ls"), mapOf("networkApprovalContext" to host))) {
            val rig = full()
            rig.ask(command, params + ("itemId" to "m65536"))
            assertAccepts(false, rig, "$params")
        }
    }

    /** The same for the numbers of requests. */
    @Test fun afterTooManyRequestsANewOneIsNotAccepted() {
        val rig = Rig()
        rig.changes(one)
        for (n in 0 until 65536) rig.c.handleServerMessage(mapOf("id" to "r$n", "method" to "a/newRequest", "params" to null))
        repeat(2) {
            val card = rig.ask(fileChange, emptyMap())
            assertTrue(card.acceptDisabled)
            assertTrue(rig.answer(card, "accept") is AnswerResult.Lost)
        }
        assertTrue(rig.answer(rig.card(), "decline") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(7 to "decline"), rig.sent)
        rig.c.reset()
        rig.sent.clear()
        rig.worksIn(whole("/work/p"))
        rig.changes(one)
        assertTrue(rig.answer(rig.ask(fileChange, emptyMap()), "accept") is AnswerResult.Won, "a new session")
    }

    /** A session past its limits accepts nothing more; saying no still works. */
    @Test fun aRefusalGoesThroughWhenTheSessionIsPastItsLimits() {
        for (kind in listOf(fileChange, command)) {
            val rig = Rig()
            rig.told(kind)
            val card = rig.ask(kind, if (kind == command) mapOf("command" to "ls") else emptyMap())
            for (n in 0..1024) rig.c.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "n$n", "cwd" to whole("/work/p")))))
            for (decision in listOf("accept", "acceptForSession")) assertEquals("sessionLimit", (rig.answer(rig.card(), decision) as AnswerResult.Lost).reason, kind)
            assertEquals(emptyList(), rig.sent, kind)
            assertTrue(rig.answer(rig.card(), "decline") is AnswerResult.Won, kind)
            assertEquals(card.requestId, rig.sent.single().first)
        }
    }

    // ── two values never look the same ────────────────────────────────────────────────────────

    /** The value a shown text was written from. `line`: a value on a line of the card's own, where line breaks and tabs are written too. */
    private fun valueOf(shown: String, line: Boolean = true): String =
        Regex("\\\\(?:u\\{([0-9a-f]+)\\}|([nt]))").replace(shown) {
            val (code, letter) = it.destructured
            when {
                code.isNotEmpty() -> String(Character.toChars(code.toInt(16)))
                !line -> it.value
                else -> if (letter == "n") "\n" else "\t"
            }
        }

    /** What an eye makes of a text: blanks at its ends and in a row are one, what a font draws as nothing is not there. */
    private fun eye(shown: String): String = java.text.Normalizer.normalize(
        shown.replace(Regex("[\\p{Cf}\\p{Cc}&&[^\\n]]|[\\u034f\\u115f\\u1160\\u17b4\\u17b5\\u180b-\\u180f\\u2800\\u3164\\uffa0\\ufe00-\\ufe0f]"), "")
            .replace(Regex("[\\p{Z}]+"), " ").trim(' '), java.text.Normalizer.Form.NFC)

    /** Values that an eye, or an older way of writing them out, takes for one another. */
    private val alike = listOf(
        "/srv/a\nb" to "/srv/a\\nb", "/srv/a\tb" to "/srv/a\\tb", "/srv/\u202ea" to "/srv/\\u{202e}a", "/srv/a\\\nb" to "/srv/a\\\\nb",
        "/srv/a\\nb" to "/srv/a\\u{5c}nb", "/srv/a" to "/srv/a ", "/srv/a b" to "/srv/a\u00a0b", "/srv/a b" to "/srv/a  b", "/srv/ab" to "/srv/a\u00adb",
        "/srv/ab" to "/srv/a\u200bb", "/srv/ab" to "/srv/a\ufe0fb", "/srv/ab" to "/srv/a\u2800b", "/srv/ab" to "/srv/a\udb40\udc41b", "/srv/\u00e9" to "/srv/e\u0301",
        "/srv/\u00c5" to "/srv/\u212b", "/srv/\u1ea1\u0302" to "/srv/\u1ead", "/srv/a" to " /srv/a", "/srv/a\ud800" to "/srv/a\ud801",
    )

    /** The one value of a request on its card: where it stands, the request that carries it, and the text of its line. */
    private class Field(val name: String, val ask: Rig.(String) -> Unit, val label: String)

    private val fields get() = listOf(
        Field("cwd", { ask(command, mapOf("command" to "ls", "cwd" to it)) }, "Working directory: "),
        Field("reason", { ask(command, mapOf("command" to "ls", "reason" to it)) }, "Reason: "),
        Field("environment", { ask(command, mapOf("command" to "ls", "environmentId" to it)) }, "Environment: "),
        Field("grantRoot", { changes(listOf(change("a.txt", update()))); ask(fileChange, mapOf("grantRoot" to it)) }, "Grant write access to: "),
        Field("read", { ask(command, permits(mapOf("read" to listOf(it)))) }, "May read: "),
        Field("write", { ask(command, permits(mapOf("write" to listOf(it)))) }, "May write: "),
        Field("entry", { ask(command, permits(mapOf("entries" to listOf(mapOf("path" to at(it), "access" to "write"))))) }, "May write: "),
        Field("subpath", { ask(command, permits(mapOf("entries" to listOf(mapOf("path" to special("project_roots", it), "access" to "read"))))) }, "May read: the project's folders, "),
        Field("file", { changes(listOf(change(whole("/work/p/x") + it, update()))); ask(fileChange, emptyMap()) }, "Change: x"),
        Field("new name", { changes(listOf(change("a.txt", update("move_path" to whole("/work/p/x") + it)))); ask(fileChange, emptyMap()) }, "Move to: x"),
    )

    @Test fun oneValueInARequestOfItsOwnReadsAsNoOtherValue() = onEdt {
        for (field in fields) for ((a, b) in alike) {
            val shown = listOf(a, b).map { value ->
                val rig = Rig()
                field.ask(rig, value)
                val name = "${field.name}: ${Json.stringify(value)}"
                // No file can have half a character in its name: it is not in the project, and the request is refused.
                if (field.label.endsWith("x") && value.last().isSurrogate()) {
                    assertAccepts(false, rig, name)
                    return@map name
                }
                val line = cardLines(rig.card()).singleOrNull { it.startsWith(field.label) } ?: error("$name: ${cardLines(rig.card())}")
                assertEquals(value, valueOf(line.removePrefix(field.label)), name)
                assertAccepts(true, rig, name)
                line
            }
            assertTrue(eye(shown[0]) != eye(shown[1]), "${field.name}: $shown")
        }
    }

    @Test fun oneCommandReadsAsNoOtherCommand() = onEdt {
        for ((a, b) in alike + listOf("ls\ta" to "ls a", "ls a" to "ls a \n", "ls \nb" to "ls\nb")) {
            val shown = listOf(a, b).map { value ->
                val rig = Rig()
                rig.ask(command, mapOf("command" to value))
                val text = areasOf(ApprovalCard(rig.card()) {}).single(::isCommand).text
                assertEquals(value, valueOf(text, line = false))
                assertAccepts(true, rig, value)
                text
            }
            // Blanks in a row are seen in the frame, whose letters are all of one width.
            if (b != "/srv/a  b") assertTrue(eye(shown[0]) != eye(shown[1]), "$shown")
        }
    }

    @Test fun aPlaceIsNotTakenForAPlaceOfAnotherKind() = onEdt {
        for ((path, other) in listOf(
            "/srv (pattern)" to glob("/srv"), "the whole disk" to special("root"), "the system's own files" to special("minimal"),
            "the project's folders" to special("project_roots"), "the project's folders, docs" to special("project_roots", "docs"),
            "the temporary folder (\$TMPDIR)" to special("tmpdir"),
        )) {
            val shown = listOf(at(path), other).map { place ->
                val rig = Rig()
                rig.ask(command, permits(mapOf("entries" to listOf(mapOf("path" to place, "access" to "write")))))
                assertAccepts(true, rig, path).lines().last()
            }
            assertTrue(shown[0] != shown[1], "$shown")
            assertEquals(path, valueOf(shown[0].removePrefix("May write: ")))
            assertFalse('\\' in shown[1], "$shown")
        }
    }

    @Test fun anOrdinaryValueIsShownAsItIs() = onEdt {
        val rig = Rig()
        val plain = "/srv/My files/\u00e9t\u00e9 (1), \u4e2d\u6587 \u0939\u093f\u0928\u094d\u0926\u0940 \ud83d\ude00.txt"
        rig.ask(command, mapOf("command" to "if a; then\n    echo '\\n' \\\\x\nfi", "cwd" to plain, "reason" to "\\\\server\\share"))
        assertEquals(
            listOf("Ragon requests command approval", "\u27e6if a; then\n    echo '\\n' \\\\x\nfi\u27e7", "Working directory: $plain", "Reason: \\\\server\\share"),
            cardLines(rig.card()),
        )
    }

    @Test fun theTitleOfAWindowNamesNoOtherFile() {
        fun title(waits: Boolean, path: String, kind: Map<String, Any?>): String {
            val rig = Rig()
            rig.changes(listOf(change(path, kind)))
            if (waits) rig.ask(fileChange, emptyMap())
            val preview = rig.c.preview("t1", "u1", "i1")!!
            return preview.title((preview.view as ApprovalCoordinator.DiffView.Files).files.single())
        }
        for (waits in listOf(true, false)) {
            assertEquals(if (waits) "Change: a\\nb.txt" else "a\\nb.txt", title(waits, "a\nb.txt", update()))
            assertTrue(title(waits, "a\nb.txt", update()) != title(waits, "a\\nb.txt", update()))
        }
        val titles = listOf("a" to "b, Move to: c", "a, Move to: b" to "c").map { (from, to) -> title(true, from, update("move_path" to to)) }
        assertEquals(2, titles.toSet().size, "$titles")
        assertEquals(titles.map(::valueOf).toSet(), setOf("Move from: a, Move to: b, Move to: c"))
        assertEquals("Move from: a.txt, Move to: b.txt", title(true, "a.txt", update("move_path" to "b.txt")))
        // The window of a patch that could not be rebuilt has the bare name.
        val rig = Rig()
        rig.changes(listOf(change("a\u202e.txt", update())))
        assertEquals("a\\u{202e}.txt", rig.c.preview("t1", "u1", "i1")!!.title("a\u202e.txt"))
    }

    /** A line that is only too long for the card, and one that ends there: drawn at the same width, they differ. */
    @Test fun aLineBreakIsNotTakenForALineThatWraps() = onEdt {
        fun drawn(params: Map<String, Any?>, which: (javax.swing.JTextArea) -> Boolean): List<Int> {
            val rig = Rig()
            rig.ask(command, params)
            val area = areasOf(ApprovalCard(rig.card()) {}).single(which)
            // Wide enough for the first half alone, too narrow for both.
            area.setSize(area.getFontMetrics(area.font).stringWidth("m".repeat(30)), 200)
            val image = java.awt.image.BufferedImage(area.width, area.height, java.awt.image.BufferedImage.TYPE_INT_RGB)
            image.createGraphics().let { area.paint(it); it.dispose() }
            assertTrue(area.preferredSize.height >= 2 * area.getFontMetrics(area.font).height, area.text)
            return image.getRGB(0, 0, image.width, image.height, null, 0, image.width).toList()
        }
        val (a, b) = "/" + "a".repeat(18) to "/" + "b".repeat(18)
        assertTrue(drawn(mapOf("command" to "$a $b"), ::isCommand) != drawn(mapOf("command" to "$a\n$b"), ::isCommand), "a command")
        val places = { text: javax.swing.JTextArea -> text.text.startsWith("May read") }
        assertTrue(drawn(permits(mapOf("read" to listOf("$a $b"))), places) != drawn(permits(mapOf("read" to listOf(a, b))), places), "places")
    }

    /** A request that came before its change can never be accepted: neither the card nor the refused answer says to wait. */
    @Test fun aRequestThatCanOnlyBeDeclinedSaysSoAndNotToWait() {
        val rig = Rig()
        val shown = rig.ask(fileChange, emptyMap())
        assertNotEquals(ApprovalText.WAITING_FOR_DETAILS, shown.dirtyMessage)
        assertEquals(Messages.text("declineOnly"), shown.dirtyMessage)
        val lost = rig.answer(shown, "accept") as AnswerResult.Lost
        assertEquals(Messages.text("declineOnly"), lost.message)
        assertTrue(rig.sent.isEmpty())
    }

    /** A folder that cannot be used for a moment leaves Accept to come back: there "wait" is right. */
    @Test fun aRequestWhoseFolderIsOutsideForAMomentSaysToWait() {
        val rig = Rig()
        rig.changes(listOf(change("a.txt", update())))
        rig.ask(fileChange, emptyMap())
        rig.worksIn(whole("/elsewhere"))
        assertEquals(ApprovalText.WAITING_FOR_DETAILS, rig.card().dirtyMessage)
        rig.worksIn(whole("/work/p"))
        assertFalse(rig.card().acceptDisabled)
    }
}
