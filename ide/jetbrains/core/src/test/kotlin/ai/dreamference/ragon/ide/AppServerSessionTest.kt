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
            Found(command.first(), FoundVia.SETTING), ClientInfo(version = "0.0.1"), listener,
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

    @Test fun staleGenerationCannotSubmitToTheCurrentChild() {
        val s = open("composer")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        val reply = s.request("turn/start", mapOf("threadId" to "old"), s.generation - 1).get(5, TimeUnit.SECONDS)
        assertTrue(isRefusal(reply))
        assertFalse(messages.any { it["method"] == "stand-in/turn" })
    }

    @Test fun oversizedFragmentAndItsSuffixAreNeverDelivered() {
        val seen = mutableListOf<String>()
        val input = ("ok\n" + "x".repeat(8193) + "\n{}\n").byteInputStream()
        assertFalse(readFrames(input, 8192, seen::add))
        assertEquals(listOf("ok"), seen)
    }

    private fun submitFirst(chipOn: Boolean) {
        val s = open("composer")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        var reads = 0
        val chip = ComposerContext(chipOn)
        assertEquals(null, chip.submit(s, "first message") {
            reads++
            IdeContext(null, listOf(FileDescriptor("one.kt", "one.kt")))
        })
        awaitUntil("typed turn") { messages.any { it["method"] == "stand-in/turn" } }
        val params = Json.asObject(messages.first { it["method"] == "stand-in/turn" }["params"])!!
        assertEquals("thread-1", params["threadId"])
        val text = Json.asObject((params["input"] as List<*>).single())!!["text"] as String
        assertEquals(if (chipOn) 1 else 0, reads)
        if (chipOn) assertTrue(text.contains("one.kt") && text.endsWith("first message")) else assertEquals("first message", text)
    }

    @Test fun firstSendWithChipOn() = submitFirst(true)
    @Test fun firstSendWithChipOff() = submitFirst(false)

    @Test fun refusedThreadStartDoesNotSendATurnOrBlockRetry() {
        val s = open("refuse-first-thread")
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        val chip = ComposerContext(false)
        assertTrue(isRefusal(chip.submit(s, "first") { error("chip is off") }))
        assertFalse(messages.any { it["method"] == "stand-in/turn" })
        assertEquals(null, chip.submit(s, "retry") { error("chip is off") })
        awaitUntil("only retry delivered") { messages.count { it["method"] == "stand-in/turn" } == 1 }
        val params = Json.asObject(messages.first { it["method"] == "stand-in/turn" }["params"])!!
        assertEquals("thread-2", params["threadId"])
    }

    @Test fun theHandshakeSendsClientInfoAndThenInitialized() {
        open()
        awaitUntil("the answer to initialize") { reconnects.isNotEmpty() }
        assertEquals("ragon_jetbrains", Json.asObject(reconnects.first()["result"])!!["echoedClient"])
        awaitUntil("the initialized notification") { messages.any { it["method"] == "stand-in/initialized-seen" } }
    }

    @Test fun theServersRequestReachesThePanelAndTheAnswerGoesBack() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        s.request("turn/start", obj("threadId" to "t1", "input" to emptyList<Any>())).get(10, TimeUnit.SECONDS)
        awaitUntil("the approval request") { messages.any { it["method"] == "item/commandExecution/requestApproval" } }
        assertEquals(null, s.send(obj("id" to "approve-1", "result" to obj("decision" to "accept"))))
        awaitUntil("the child's echo") { messages.any { it["method"] == "stand-in/approval-answered" } }
    }

    @Test fun aRefusalTheBridgeWritesReachesThePanelWithItsIdAndCompletesAnInternalRequest() {
        val s = open()
        awaitUntil("initialize") { reconnects.isNotEmpty() }
        // The panel's refused request: the refusal comes back as a line, with the id, and the call itself wrote it.
        assertEquals(null, s.send(obj("id" to 5L, "method" to "feedback/upload", "params" to obj())))
        awaitUntil("the refusal") { messages.any { it["id"] == 5L && isRefusal(it) } }
        // The session's own refused request completes with the refusal.
        assertTrue(isRefusal(s.request("feedback/upload", obj()).get(5, TimeUnit.SECONDS)))
        assertFalse(isRefusal(s.request("thread/list", obj("limit" to 1L)).get(10, TimeUnit.SECONDS)))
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
        assertEquals(listOf("/opt/ragon/bin/ragon", "ide-bridge", "--stdio", "--cwd", "/work/p"), bridgeCommand(found, File("/work/p")))
        assertTrue(listOf("app-server", "features.code_mode_host=true").none { it in bridgeCommand(found, File("/work/p")) })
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
