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
        override fun message(message: Map<String, Any?>, generation: Int) { messages.add(message) }
        override fun diagnostic(text: String) { diagnostics.add(text) }
        override fun exited(code: Int?) { exits.add(code) }
        override fun initialized(answer: Map<String, Any?>) { reconnects.add(answer) }
        override fun initializeFailed(reason: String) { diagnostics.add(reason) }
    }
    private val reconnects = CopyOnWriteArrayList<Map<String, Any?>>()

    private fun java() = File(System.getProperty("java.home"), "bin/java").path

    private fun open(mode: String = "normal", vararg extra: String, restart: RestartPolicy? = null, requestTimeoutMs: Long = 30_000): AppServerSession {
        val command = listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", mode) + extra
        return AppServerSession(
            Found(command.first(), FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener,
            restart = restart, command = command, requestTimeoutMs = requestTimeoutMs,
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
        // Without it the app-server leaves a command approval's `additionalPermissions` out.
        assertEquals(mapOf("experimentalApi" to true), Json.asObject(reconnects.first()["result"])!!["echoedCapabilities"])
        awaitUntil("the initialized notification") { messages.any { it["method"] == "stand-in/initialized-seen" } }
    }

    @Test fun aPrimaryThatIsAwayLongerThanARequestMayTakeDoesNotFailTheStart() {
        open("waits", requestTimeoutMs = 200)
        awaitUntil("the answer to initialize") { reconnects.isNotEmpty() }
        assertEquals(1, diagnostics.size, diagnostics.toString())
        assertTrue("Waiting for the primary" in diagnostics.single())
    }

    @Test fun aBridgeWithoutAFeatureFrameLeavesApprovalsOff() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        assertEquals(null, s.approvalGeneration)
    }

    @Test fun onlyBooleanTrueEnablesApprovalsInTheInitializedChild() {
        for ((setting, enabled) in listOf("false" to false, "string" to false, "true" to true)) {
            reconnects.clear()
            val s = open("ide-features", setting)
            try {
                awaitUntil("initialize with $setting") { reconnects.isNotEmpty() }
                assertEquals(enabled, s.approvalGeneration != null, setting)
                assertFalse(messages.any { "__ragonIdeFeatures" in it })
            } finally {
                s.stop()
            }
            assertEquals(null, s.approvalGeneration)
        }
    }

    @Test fun theServersRequestReachesThePanelAndTheAnswerGoesBack() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        s.request("turn/start", obj("threadId" to "t1", "input" to emptyList<Any>())).get(10, TimeUnit.SECONDS)
        awaitUntil("the approval request") { messages.any { it["method"] == "item/commandExecution/requestApproval" } }
        assertEquals(null, s.send(obj("id" to "approve-1", "result" to obj("decision" to "accept"))))
        awaitUntil("the child's echo") { messages.any { it["method"] == "stand-in/approval-answered" } }
    }

    @Test fun unsupportedServerRequestGetsAMethodNotFoundReply() {
        val s = open("unsupported-request")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        s.request("turn/start", obj("threadId" to "t1", "input" to emptyList<Any>())).get(10, TimeUnit.SECONDS)
        awaitUntil("the approval request") { messages.any { it["method"] == "item/commandExecution/requestApproval" } }
        assertEquals(null, s.send(obj("id" to "approve-1", "result" to obj("decision" to "decline"))))
        awaitUntil("the approval reply") { messages.any { it["method"] == "stand-in/approval-answered" } }
        val answer = messages.singleOrNull { it["method"] == "stand-in/unsupported-answered" }
        val response = Json.asObject(answer?.get("params"))
        assertEquals(-32601L, Json.asObject(response?.get("error"))?.get("code"))
        assertTrue(messages.any { it["method"] == "item/tool/requestUserInput" })
    }

    @Test fun aRefusalTheBridgeWritesReachesThePanelWithItsIdAndCompletesAnInternalRequest() = refusalGoesBothWays("normal")

    @Test fun aLateRefusalIsWaitedFor() = refusalGoesBothWays("late-refusal")

    private fun refusalGoesBothWays(mode: String) {
        val s = open(mode)
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        // The panel's refused request: the refusal comes back as a line, with the id, and the call itself wrote it.
        assertEquals(null, s.send(obj("id" to 5L, "method" to "feedback/upload", "params" to obj())))
        awaitUntil("the refusal") { messages.any { it["id"] == 5L && isRefusal(it) } }
        // The session's own refused request completes with the refusal. The answer is the signal waited for: a time of the
        // test's own would fail on a loaded machine, and the session ends a request that is never answered by itself.
        val asked = System.nanoTime()
        assertTrue(isRefusal(s.request("feedback/upload", obj()).get()))
        if (mode == "late-refusal") {
            assertTrue(System.nanoTime() - asked >= TimeUnit.SECONDS.toNanos(5), "the refusal was immediate")
        }
        assertFalse(isRefusal(s.request("thread/list", obj("limit" to 1L)).get()))
    }

    @Test fun anAccountMessageGoesToTheBridgeAsItsOwnFrame() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        assertEquals(null, s.account(obj("type" to "account/state")))
        awaitUntil("the account answer") { messages.any { it[ACCOUNT] != null } }
    }

    @Test fun stderrAndNonProtocolLinesGoToDiagnosticsNotToThePanel() {
        val s = open("chatty")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        awaitUntil("all diagnostics") { diagnostics.containsAll(listOf("waiting for the model server", "not json at all", "bridge says hello")) }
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
            Found("/nonexistent/ragon", FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener,
            restart = null,
        )
        session = s
        s.start()
        assertTrue(diagnostics.any { it.startsWith("could not start /nonexistent/ragon") })
        assertFalse(s.running)
    }

    @Test fun theChildIsTheBridgeWithTheProjectFolderAndNeverTheAppServer() {
        val found = Found("/opt/ragon/bin/ragon", FoundVia.SETTING)
        assertEquals(listOf("/opt/ragon/bin/ragon", "ide-bridge", "--stdio"), bridgeCommand(found, null))
        assertEquals(listOf("/opt/ragon/bin/ragon", "ide-bridge", "--stdio", "--cwd", whole("/work/p")), bridgeCommand(found, File(whole("/work/p"))))
        assertTrue(listOf("app-server", "features.code_mode_host=true").none { it in bridgeCommand(found, File(whole("/work/p"))) })
    }

    @Test fun aRagonWithoutTheBridgeCommandEndsFailedAndNothingElseIsStarted() {
        val dir = java.nio.file.Files.createTempDirectory("ragon-old").toFile()
        try {
            val log = File(dir, "argv.log")
            val script = File(dir, "ragon")
            // An older ragon: it knows no `ide-bridge`, writes its argument line and exits at once.
            script.writeText("#!/bin/sh\necho \"$*\" >> '${log.path}'\necho 'error: unrecognized subcommand' >&2\nexit 2\n")
            script.setExecutable(true)
            val s = AppServerSession(
                Found(script.path, FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener,
                restart = RestartPolicy(max = 2, delayMs = 20),
            )
            session = s
            s.start()
            awaitUntil("the second launch and the exits") { log.exists() && log.readLines().size >= 3 && exits.size >= 3 }
            Thread.sleep(300)
            assertTrue(log.readLines().all { it == "ide-bridge --stdio" }, "only the bridge may be started: ${log.readLines()}")
            assertFalse(s.running)
            assertTrue(isRefusal(s.send(obj("id" to 1L, "method" to "thread/list", "params" to obj()))), "nothing can take the message")
            assertTrue(diagnostics.any { it.contains("unrecognized subcommand") })
        } finally {
            session?.stop()
            dir.deleteRecursively()
        }
    }
}
