package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/** The session against a stand-in server: a real child process, no IDE. */
class AppServerSessionTest {
    private val messages = CopyOnWriteArrayList<Map<String, Any?>>()
    private val diagnostics = CopyOnWriteArrayList<String>()
    private val exits = CopyOnWriteArrayList<Int?>()
    private var session: AppServerSession? = null

    private val listener = object : SessionListener {
        override fun message(message: Map<String, Any?>) { messages.add(message) }
        override fun diagnostic(text: String) { diagnostics.add(text) }
        override fun exited(code: Int?) { exits.add(code) }
        override fun initialized(answer: Map<String, Any?>) { reconnects.add(answer) }
        override fun initializeFailed(reason: String) { diagnostics.add(reason) }
    }
    private val reconnects = CopyOnWriteArrayList<Map<String, Any?>>()

    private fun java() = File(System.getProperty("java.home"), "bin/java").path

    private fun open(mode: String = "normal", vararg extra: String, restart: RestartPolicy? = null): AppServerSession {
        val command = listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", mode) + extra
        return AppServerSession(
            Found(command.first(), FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener, { PlainPrompts() },
            restart = restart, command = command,
        ).also { session = it; it.start() }
    }

    private fun awaitUntil(what: String, ms: Long = 20_000, condition: () -> Boolean) {
        val end = System.nanoTime() + ms * 1_000_000
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    // TestNG keeps one instance for all the tests of a class, so each starts from nothing.
    @BeforeTest fun reset() { messages.clear(); diagnostics.clear(); exits.clear(); reconnects.clear(); session = null }

    @AfterTest fun tearDown() { session?.stop() }

    @Test fun theHandshakeSendsClientInfoAndThenInitialized() {
        open()
        awaitUntil("the answer to initialize") { reconnects.isNotEmpty() }
        assertEquals("ragon_jetbrains", Json.asObject(reconnects.first()["result"])!!["echoedClient"])
        awaitUntil("the initialized notification") { messages.any { it["method"] == "stand-in/initialized-seen" } }
    }

    @Test fun anApprovalIsAnsweredOnceAndOnlyWhenTheServerAsked() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        val answer = obj("id" to "approve-1", "result" to obj("decision" to "accept"))
        // Not asked yet: refused, nothing reaches the child.
        assertTrue(isRefusal(s.send(answer)))
        s.request("turn/start", obj("threadId" to "t1", "input" to emptyList<Any>())).get(10, TimeUnit.SECONDS)
        awaitUntil("the approval request") { messages.any { it["method"] == "item/commandExecution/requestApproval" } }
        assertEquals(null, s.send(answer))
        awaitUntil("the child's echo") { messages.any { it["method"] == "stand-in/approval-answered" } }
        assertTrue(isRefusal(s.send(answer)), "a second answer must be refused")
    }

    @Test fun aRefusedRequestNeverReachesTheChildAndCompletesWithTheRefusal() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        val answer = s.request("feedback/upload", obj()).get(5, TimeUnit.SECONDS)
        assertTrue(isRefusal(answer))
        // Still alive and answering afterwards.
        assertFalse(isRefusal(s.request("thread/list", obj("limit" to 1L)).get(10, TimeUnit.SECONDS)))
    }

    @Test fun theReplyToAPanelRequestReachesThePanel() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        // The panel's own request, with an id of its own: no future waits for it.
        assertEquals(null, s.send(obj("id" to 7L, "method" to "thread/list", "params" to obj("limit" to 1L))))
        awaitUntil("the reply") { messages.any { it["id"] == 7L && Json.asObject(it["result"])?.get("ok") == true } }
        // An error reply goes the same way.
        assertEquals(null, s.send(obj("id" to "p-2", "method" to "thread/read", "params" to obj("threadId" to "t1"))))
        awaitUntil("the error reply") { messages.any { it["id"] == "p-2" && it["error"] != null } }
    }

    @Test fun aPanelIdThatIsASessionIdIsRefusedAndTheSessionsOwnAnswerIsNotEaten() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        assertTrue(isRefusal(s.send(obj("id" to "${INTERNAL_ID_PREFIX}1", "method" to "thread/list", "params" to obj()))))
        // A panel id equal to the number of the session's first request does not collide with it.
        assertEquals(null, s.send(obj("id" to 1L, "method" to "thread/list", "params" to obj())))
        awaitUntil("the panel's reply to id 1") { messages.any { it["id"] == 1L } }
    }

    @Test fun aStoppedSessionNeverSpawnsAgain() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        s.stop()
        s.start()
        assertFalse(s.running)
    }

    @Test fun stderrAndNonProtocolLinesGoToDiagnosticsNotToThePanel() {
        val s = open("chatty")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        awaitUntil("both diagnostics") { diagnostics.contains("waiting for the model server") && diagnostics.contains("not json at all") }
        assertTrue(messages.none { it.containsKey(FAILED) })
    }

    @Test fun stopReportsTheExitOnceAndFailsWhatWasWaiting() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        s.stop()
        assertFalse(s.running)
        assertEquals(listOf<Int?>(null), exits.toList())
        assertNotNull(s.send(obj("id" to 9L, "method" to "thread/list", "params" to obj())), "no child to take it")
    }

    @Test fun anUnexpectedExitRestartsTheChildAndTheFilterStartsClean() {
        val marker = File.createTempFile("ragon-standin", ".marker").also { it.delete() }
        try {
            val restarted = CountDownLatch(1)
            val s = AppServerSession(
                Found(java(), FoundVia.SETTING), ClientInfo(version = "0.0.1"),
                object : SessionListener by listener {
                    override fun exited(code: Int?) { listener.exited(code); }
                },
                { PlainPrompts() },
                restart = RestartPolicy(max = 2, delayMs = 20),
                command = listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", "die-first", marker.path),
            )
            session = s
            s.start()
            awaitUntil("the first exit") { exits.contains(3) }
            awaitUntil("the restarted child") { s.running }
            // The restarted child is told who the client is again, without anyone asking.
            awaitUntil("the second initialize") { reconnects.isNotEmpty() }
            assertEquals("ragon_jetbrains", Json.asObject(reconnects.first()["result"])!!["echoedClient"])
            restarted.countDown()
        } finally {
            marker.delete()
        }
    }

    @Test fun aBinaryThatCannotStartIsReportedNotThrown() {
        val s = AppServerSession(
            Found("/nonexistent/ragon", FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener, { PlainPrompts() },
            restart = null,
        )
        session = s
        s.start()
        assertTrue(diagnostics.any { it.startsWith("could not start /nonexistent/ragon") })
        assertFalse(s.running)
    }
}
