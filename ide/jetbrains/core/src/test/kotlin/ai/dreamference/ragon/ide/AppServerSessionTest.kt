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
        override fun reconnected(answer: Map<String, Any?>) { reconnects.add(answer) }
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
        val s = open()
        val answer = s.handshake()
        assertEquals("ragon_jetbrains", Json.asObject(answer["result"])!!["echoedClient"])
        awaitUntil("the initialized notification") { messages.any { it["method"] == "stand-in/initialized-seen" } }
    }

    @Test fun anApprovalIsAnsweredOnceAndOnlyWhenTheServerAsked() {
        val s = open()
        s.handshake()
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
        s.handshake()
        val answer = s.request("feedback/upload", obj()).get(5, TimeUnit.SECONDS)
        assertTrue(isRefusal(answer))
        // Still alive and answering afterwards.
        assertFalse(isRefusal(s.request("thread/list", obj("limit" to 1L)).get(10, TimeUnit.SECONDS)))
    }

    @Test fun stderrAndNonProtocolLinesGoToDiagnosticsNotToThePanel() {
        val s = open("chatty")
        s.handshake()
        awaitUntil("both diagnostics") { diagnostics.contains("waiting for the model server") && diagnostics.contains("not json at all") }
        assertTrue(messages.none { it.containsKey(FAILED) })
    }

    @Test fun stopReportsTheExitOnceAndFailsWhatWasWaiting() {
        val s = open()
        s.handshake()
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

    @Test fun aChildThatStartsAfterAFailedFirstSpawnIsInitializedAgain() {
        if (File.separatorChar != '/') return
        val script = File.createTempFile("ragon-standin", ".sh").also { it.delete() }
        try {
            val s = AppServerSession(
                Found(script.path, FoundVia.SETTING), ClientInfo(version = "0.0.1"),
                object : SessionListener by listener {
                    override fun diagnostic(text: String) {
                        listener.diagnostic(text)
                        if (text.startsWith("could not start") && !script.exists()) {
                            script.writeText("#!/bin/sh\nexec ${java()} -cp '${System.getProperty("java.class.path")}' ai.dreamference.ragon.ide.StandInServer normal\n")
                            script.setExecutable(true)
                        }
                    }
                },
                { PlainPrompts() },
                restart = RestartPolicy(max = 2, delayMs = 50),
            )
            session = s
            s.start()
            awaitUntil("the child after the failed spawn") { s.running }
            awaitUntil("the initialize of that child") { reconnects.isNotEmpty() }
            assertEquals("ragon_jetbrains", Json.asObject(reconnects.first()["result"])!!["echoedClient"])
        } finally {
            script.delete()
        }
    }
}
