package ai.dreamference.ragon.ide

import javax.swing.SwingUtilities
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/**
 * Every order in which the server can say what an approval depends on. The rule is written a second time here, in
 * [Rule], from the events alone: a request is judged by what was known when it first came. Each order is played to a
 * coordinator of its own, and its card, its diff window and what is written to the server are held to the rule.
 */
class ApprovalOrdersTest {
    private enum class Event { RIGHT, WRONG, ASK, NEW, CHANGE, END, FOLDER }

    private enum class Request(val method: String, val right: String, val own: Map<String, Any?>) {
        FILE("item/fileChange/requestApproval", "fileChange", emptyMap()),
        /** A command request that has its command itself. */
        COMMAND("item/commandExecution/requestApproval", "commandExecution", mapOf("command" to "ls")),
        /** A network request: its command is the item's, and with no item it is one for a host. */
        HOST("item/commandExecution/requestApproval", "commandExecution", mapOf("networkApprovalContext" to mapOf("host" to "files.example", "protocol" to "https"))),
    }

    /** `wrong`: what the item is said to be by WRONG. `start`, `folder`: where the thread works before and after FOLDER; null when nobody said. */
    private class Case(val request: Request, val wrong: String, val start: String? = ONE, val folder: String = TWO) {
        override fun toString() = "$request, wrong=$wrong, $start then $folder"
    }

    /** What the events mean for an approval. It asks nothing of the plugin. */
    private class Rule(private val case: Case) {
        private class First(val sound: Boolean, val told: Int)

        private val file = case.request == Request.FILE
        private val kinds = HashSet<String>()
        private var text: String? = null
        private var status = ""
        /** How often the list or the command, or its state, became another. */
        private var told = 0
        private var folder = case.start
        private val first = HashMap<Int, First>()
        private val over = HashSet<Int>()
        var waiting: Int? = null
            private set

        private fun tell(kind: String, text: String, status: String) {
            kinds.add(kind)
            val now = if (this.status == "completed") "completed" else status
            if (told == 0 || this.text != text || this.status != now) told++
            this.text = text
            this.status = now
        }

        /** Nothing said speaks against an approval. A command may have an item that was never told; a change may not. */
        private fun clean(): Boolean = kinds.all { it == case.request.right } &&
            (if (told == 0) !file else status == "inProgress") && (!file || (folder != null && folder != OUTSIDE))

        fun hear(event: Event) {
            when (event) {
                Event.RIGHT -> tell(case.request.right, "one", "inProgress")
                Event.CHANGE -> tell(case.request.right, "two", if (file) status else "inProgress")
                Event.END -> tell(case.request.right, "one", "completed")
                Event.WRONG -> kinds.add(case.wrong)
                Event.FOLDER -> folder = case.folder
                Event.ASK, Event.NEW -> {
                    val id = idOf(event)
                    first.getOrPut(id) { First(clean(), told) }
                    waiting?.let { if (it != id) over.add(it) }
                    waiting = id
                }
            }
        }

        fun approvable(): Boolean {
            val id = waiting ?: return false
            val asked = first.getValue(id)
            val same = told == asked.told || (case.request == Request.COMMAND && asked.told == 0 && told == 1)
            return asked.sound && id !in over && same && clean()
        }
    }

    private class Play(private val case: Case) {
        val sent = ArrayList<Pair<Any, Any>>()
        val c = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any): Boolean = sent.add(id to decision)
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
            },
            object : BufferState { override fun isDirty(fsPath: String) = false },
            { listOf("/work/p") },
            object : FileSystemReader {
                override fun readText(path: String): String? = "a\nb\n"
                override fun realpath(path: String): String? = path
                override fun isSymlink(path: String) = false
            },
        )
        private val ids = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1", "itemId" to "i1")

        private fun says(method: String, params: Map<String, Any?>) = c.handleServerMessage(mapOf("method" to method, "params" to params))
        private fun worksIn(folder: String) = says("thread/started", mapOf("thread" to mapOf("id" to "t1", "cwd" to folder)))
        private fun changes(text: String) = listOf(mapOf("path" to "$text.txt", "kind" to mapOf("type" to "update"), "diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"))
        private fun item(type: String, text: String, status: String, method: String = "item/started") = says(method, ids - "itemId" +
            ("item" to mapOf("type" to type, "id" to "i1", "status" to status, "command" to text, "changes" to changes(text))))

        init { case.start?.let(::worksIn) }

        fun hear(event: Event) {
            when (event) {
                Event.RIGHT -> item(case.request.right, "one", "inProgress")
                Event.WRONG -> item(case.wrong, "one", "inProgress")
                Event.CHANGE -> if (case.request == Request.FILE) says("item/fileChange/patchUpdated", ids + ("changes" to changes("two")))
                    else item(case.request.right, "two", "inProgress")
                Event.END -> item(case.request.right, "one", "completed", "item/completed")
                Event.FOLDER -> worksIn(case.folder)
                Event.ASK, Event.NEW -> c.handleServerMessage(mapOf("id" to idOf(event), "method" to case.request.method, "params" to ids + case.request.own))
            }
        }

        fun cards(): List<PendingApproval> = c.pendingFileApprovals() + c.pendingCommandApprovals()
        fun window(): ApprovalCoordinator.Preview? = c.preview("t1", "u1", "i1")
        fun answer(card: PendingApproval, decision: String) =
            if (card.kind == ApprovalKind.FILE_CHANGE) c.answerFileChange(card, decision) else c.answerCommand(card, decision)
    }

    /** Plays one order, and holds each card and window there was on the way to the rule at its end. Returns whether it could be accepted. */
    private fun check(case: Case, order: List<Event>, turn: Int): Boolean? {
        val name = "$case: $order"
        val rule = Rule(case)
        val play = Play(case)
        val cards = ArrayList<PendingApproval>()
        val windows = ArrayList<ApprovalCoordinator.Preview>()
        for (event in order) {
            rule.hear(event)
            play.hear(event)
            cards.addAll(play.cards())
            play.window()?.let(windows::add)
        }
        assertEquals(listOfNotNull<Any>(rule.waiting), play.cards().map { it.requestId }, name)
        val waiting = rule.waiting ?: return null
        val ok = rule.approvable()
        val file = case.request == Request.FILE
        val card = play.cards().single()
        val window = play.window()
        assertEquals(ok, !card.acceptDisabled, "$name: Accept on the card")
        assertEquals(ok && file, window?.acceptOffered ?: false, "$name: Accept in the window")
        // What may not be accepted is accepted by nothing there ever was, and an ended request by nothing at all.
        for (old in cards) if (!ok || old.requestId != waiting) for (decision in APPROVING) {
            assertTrue(play.answer(old, decision) is AnswerResult.Lost, "$name: $decision on a card of ${old.requestId}")
        }
        for (old in windows) if (!ok || old.pending?.requestId != waiting) for (decision in APPROVING) {
            assertTrue(play.c.answerFromDiff(old, decision) is AnswerResult.Lost, "$name: $decision in a window of ${old.pending?.requestId}")
        }
        assertEquals(emptyList(), play.sent, "$name: sent before the answer")
        val decision = if (ok) "accept" else "decline"
        if (order.size <= 4) {
            val drawn = ApprovalCard(card) { play.answer(card, it) }
            assertEquals(ok, drawn.accept.isEnabled, "$name: the button")
            drawn.accept.doClick(0)
            if (!ok) drawn.decline.doClick(0)
        } else {
            val won = if (ok && file && turn % 2 == 0) play.c.answerFromDiff(window!!, decision) else play.answer(card, decision)
            assertTrue(won is AnswerResult.Won, "$name: $decision")
        }
        assertEquals(listOf<Pair<Any, Any>>(waiting to decision), play.sent, name)
        return ok
    }

    /** What was answered is no question any more: the same message once more is refused, whatever the answer was. */
    @Test fun anAnsweredRequestIsAcceptedNoSecondTime() {
        for (case in file + commands) for (order in orders(twice).filter { it.size <= 4 }) for (decision in listOf("accept", "decline")) {
            val play = Play(case)
            order.forEach(play::hear)
            val card = play.cards().singleOrNull() ?: continue
            if (play.answer(card, decision) !is AnswerResult.Won) continue
            play.hear(if (card.requestId == 7) Event.ASK else Event.NEW)
            val again = play.cards().single()
            assertTrue(again.acceptDisabled, "$case: $order, $decision")
            for (approving in APPROVING) assertTrue(play.answer(again, approving) is AnswerResult.Lost, "$case: $order, $decision")
            assertEquals(1, play.sent.size, "$case: $order, $decision")
        }
    }

    /** Every order of every choice of the events: each beginning of an order is an order too. ASK comes up to twice, as the same request sent again. */
    private fun orders(events: List<Event>): List<List<Event>> {
        val found = ArrayList<List<Event>>()
        fun grow(order: List<Event>, left: List<Event>) {
            if (order.isNotEmpty()) found.add(order)
            for (next in left.distinct()) grow(order + next, left - next)
        }
        grow(emptyList(), events)
        return found.sortedBy { it.size }
    }

    private fun onEdt(block: () -> Unit) {
        var failure: Throwable? = null
        SwingUtilities.invokeAndWait { try { block() } catch (t: Throwable) { failure = t } }
        failure?.let { throw it }
    }

    private val file = listOf(
        Case(Request.FILE, "commandExecution"), Case(Request.FILE, "agentMessage", ONE, OUTSIDE), Case(Request.FILE, "commandExecution", OUTSIDE, ONE),
        Case(Request.FILE, "agentMessage", null, ONE))
    private val commands = listOf(Request.COMMAND, Request.HOST).flatMap { listOf(Case(it, "fileChange"), Case(it, "agentMessage")) }

    /** The orders do not touch each other, so they are played side by side; those whose buttons are pressed, on the thread of the buttons. */
    private fun walk(case: Case, events: List<Event>) {
        val orders = orders(events).withIndex().toList()
        fun verdict(order: IndexedValue<List<Event>>): Any =
            try { check(case, order.value, order.index) ?: "nothing waits" } catch (failure: AssertionError) { failure }
        val (short, long) = orders.partition { it.value.size <= 4 }
        val verdicts = ArrayList<Any>()
        onEdt { short.mapTo(verdicts, ::verdict) }
        verdicts.addAll(long.parallelStream().map(::verdict).toList())
        val wrong = verdicts.filterIsInstance<AssertionError>()
        assertTrue(wrong.isEmpty(), "${wrong.size} of ${orders.size} orders, the shortest first:\n" + wrong.take(25).joinToString("\n") { it.message.orEmpty() })
        // Both answers were asked for, many times over.
        val (yes, no) = verdicts.count { it == true } to verdicts.count { it == false }
        assertTrue(yes >= 5 && no > yes, "$case: $yes accepted, $no refused")
    }

    private val twice = Event.entries + Event.ASK

    @Test fun everyOrderOfAFileRequest() = file.forEach { walk(it, twice) }

    /** Where a thread works says nothing of a command: the rule has no word on it, and the orders with it hold too. */
    @Test fun everyOrderOfACommandRequest() = commands.forEach { walk(it, twice) }

    /** The rule itself, in orders whose answer was written down by hand. */
    @Test fun theRuleSaysWhatWasDecided() = onEdt {
        val (right, wrong, ask, new, change) = listOf(Event.RIGHT, Event.WRONG, Event.ASK, Event.NEW, Event.CHANGE)
        val (end, folder) = listOf(Event.END, Event.FOLDER)
        val table = listOf(
            // The complete request, and what takes nothing from it.
            listOf(right, ask) to "yes yes yes", listOf(right, ask, ask) to "yes yes yes", listOf(right, right, ask, right) to "yes yes yes",
            // Nothing was known: a change cannot be approved, a command stands for itself, a host for itself until its command is told.
            listOf(ask) to "no yes yes", listOf(ask, right) to "no yes no", listOf(ask, right, ask) to "no yes no", listOf(ask, right, new) to "yes yes yes",
            listOf(change, ask) to "no yes yes", listOf(change, right, ask) to "yes yes yes",
            // Another kind, whenever it is said.
            listOf(wrong, ask) to "no no no", listOf(ask, wrong) to "no no no", listOf(wrong, right, ask) to "no no no", listOf(right, wrong, ask) to "no no no",
            listOf(right, ask, wrong) to "no no no", listOf(wrong, ask, right) to "no no no", listOf(wrong, ask, right, ask) to "no no no", listOf(wrong, ask, right, new) to "no no no",
            // News after the question; a new question is about what is known then.
            listOf(right, ask, change) to "no no no", listOf(right, ask, change, right) to "no no no", listOf(right, ask, change, ask) to "no no no", listOf(right, ask, change, new) to "yes yes yes",
            // The end of the item.
            listOf(right, end, ask) to "no no no", listOf(right, ask, end) to "no no no", listOf(end, right, ask) to "no no no", listOf(ask, end, right, new) to "no no no",
            // A newer question about the call ends the older for good.
            listOf(right, ask, new) to "yes yes yes", listOf(right, ask, new, ask) to "no no no", listOf(right, new, ask) to "yes yes yes",
            // Another folder of the project is a new card for the same question.
            listOf(right, folder, ask) to "yes yes yes", listOf(right, ask, folder) to "yes yes yes", listOf(ask, right, folder, ask) to "no yes no",
        )
        for ((order, answers) in table) for ((case, answer) in listOf(file[0], commands[0], commands[2]).zip(answers.split(" "))) {
            assertEquals(answer == "yes", check(case, order, 0), "$case: $order")
        }
        // A folder outside the project, and one that is named only after the question.
        for ((order, bad, late) in listOf(
            Triple(listOf(right, ask), true, false), Triple(listOf(right, ask, folder), false, false),
            Triple(listOf(right, folder, ask), false, true), Triple(listOf(right, ask, folder, ask), false, false), Triple(listOf(right, ask, folder, new), false, true),
        )) {
            assertEquals(bad, check(file[1], order, 0), "${file[1]}: $order")
            for (case in file.drop(2)) assertEquals(late, check(case, order, 0), "$case: $order")
        }
    }

    private companion object {
        const val ONE = "/work/p/one"
        const val TWO = "/work/p/two"
        const val OUTSIDE = "/elsewhere"
        val APPROVING = listOf("accept", "acceptForSession")
        fun idOf(event: Event) = if (event == Event.NEW) 8 else 7
    }
}
