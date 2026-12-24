package ai.dreamference.ragon.ide

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Error and lifecycle paths of the session and the controller that the happy-path tests leave out. */
class SessionErrorPathsTest {
    private val diagnostics = CopyOnWriteArrayList<String>()
    private val created = CopyOnWriteArrayList<AppServerSession>()
    private var controller: ProjectController? = null
    private val listener = object : SessionListener {
        override fun message(message: Map<String, Any?>, generation: Int) {}
        override fun diagnostic(text: String) { diagnostics.add(text) }
        override fun exited(code: Int?) {}
    }

    private fun java() = File(System.getProperty("java.home"), "bin/java").path
    private fun standIn() = listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", "normal")

    private fun awaitUntil(what: String, ms: Long = 20_000, condition: () -> Boolean) {
        val end = System.nanoTime() + ms * 1_000_000
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    private fun session(command: List<String>): AppServerSession =
        AppServerSession(Found(command.first(), FoundVia.SETTING), ClientInfo(version = "0"), listener, restart = null, command = command)
            .also { created.add(it) }

    @BeforeTest fun reset() { diagnostics.clear(); created.clear(); controller = null }
    @AfterTest fun tearDown() { controller?.dispose(); created.forEach { it.stop() } }

    @Test fun aPanelMessageCannotTakeAnIdTheSessionReservesForItsOwnRequests() {
        val s = session(standIn()); s.start()
        awaitUntil("running") { s.running }
        val refused = s.send(obj("id" to "${INTERNAL_ID_PREFIX}1", "method" to "thread/list", "params" to obj()))
        assertTrue(isRefusal(refused))
        assertTrue((refused!![FAILED] as String).contains("reserved"))
        // An ordinary id still goes through.
        assertNull(s.send(obj("id" to 7L, "method" to "thread/list", "params" to obj())))
    }

    @Test fun aStoppedSessionNeverSpawnsAgain() {
        val s = session(standIn()); s.start()
        awaitUntil("running") { s.running }
        s.stop()
        s.start()
        Thread.sleep(200)
        assertFalse(s.running)
    }

    @Test fun anInternalRequestWithoutAChildIsCompletedWithTheRefusalAtOnce() {
        val s = session(standIn()) // never started
        val future = s.request("thread/list", obj())
        assertTrue(future.isDone)
        assertTrue(isRefusal(future.get()))
    }

    @Test fun accountMessagesAreRefusedWithoutAChild() {
        val s = session(standIn())
        assertTrue(isRefusal(s.account(obj("method" to "account/read"))))
    }

    @Test fun aMissingBinaryShowsInstallHelpAndCreatesNoSession() {
        val c = ProjectController(
            find = { null }, missing = { RagonFinder.notInstalled() },
            newSession = { f, l -> AppServerSession(f, ClientInfo(version = "0"), l).also { created.add(it) } },
            executor = { it.run() },
        ).also { controller = it }
        c.ensureStarted()
        assertTrue(c.state is RagonState.MissingBinary)
        assertTrue(created.isEmpty())
        assertNull(c.currentSession())
    }

    @Test fun ensureStartedAfterDisposeAndWhileAChildRunsStartsNothingMore() {
        val queued = ArrayDeque<Runnable>()
        val c = ProjectController(
            find = { Found(java(), FoundVia.SETTING) }, missing = { RagonFinder.notInstalled() },
            newSession = { f, l -> AppServerSession(f, ClientInfo(version = "0"), l, restart = null, command = standIn()).also { created.add(it) } },
            executor = { queued.addLast(it) },
        ).also { controller = it }
        c.ensureStarted(); c.ensureStarted()
        // A second request supersedes the queued one: both may be queued, but only the latest starts a child.
        while (queued.isNotEmpty()) queued.removeFirst().run()
        assertEquals(1, created.size, "a superseded queued start creates no child")
        awaitUntil("ready") { c.state is RagonState.Ready }
        c.ensureStarted()
        assertTrue(queued.isEmpty(), "a running child is not started again")
        c.dispose()
        c.ensureStarted()
        assertTrue(queued.isEmpty(), "a disposed project starts nothing")
        assertNull(c.currentSession())
    }

    @Test fun anErrorAnswerToInitializeEndsFailedNotReady() {
        val dir = Files.createTempDirectory("ragon-refuse").toFile()
        try {
            val script = File(dir, "ragon")
            script.writeText("#!/bin/sh\nread line\necho '{\"id\":\"${INTERNAL_ID_PREFIX}1\",\"error\":{\"code\":-1,\"message\":\"no\"}}'\nsleep 30\n")
            script.setExecutable(true)
            val c = ProjectController(
                find = { Found(script.path, FoundVia.SETTING) }, missing = { RagonFinder.notInstalled() },
                newSession = { f, l -> AppServerSession(f, ClientInfo(version = "0"), l, restart = null, command = listOf(script.path)).also { created.add(it) } },
                executor = { it.run() },
            ).also { controller = it }
            c.ensureStarted()
            awaitUntil("failed") { c.state is RagonState.Failed }
            assertEquals("ragon app-server refused initialize", (c.state as RagonState.Failed).reason)
        } finally {
            controller?.dispose(); created.forEach { it.stop() }; dir.deleteRecursively()
        }
    }
}
