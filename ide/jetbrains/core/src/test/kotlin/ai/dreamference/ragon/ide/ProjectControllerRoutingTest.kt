package ai.dreamference.ragon.ide

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNotSame
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** What a project window's controller routes (messages, log lines, observers, the live session) and how it shows a dying child. */
class ProjectControllerRoutingTest {
    private val queued = ArrayDeque<Runnable>()
    private val created = CopyOnWriteArrayList<AppServerSession>()
    private val states = CopyOnWriteArrayList<RagonState>()
    private val logs = CopyOnWriteArrayList<String>()
    private val messages = CopyOnWriteArrayList<Map<String, Any?>>()
    private var controller: ProjectController? = null

    private fun java() = File(System.getProperty("java.home"), "bin/java").path
    private fun standIn(vararg args: String) =
        listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer") + args

    private fun make(command: List<String>): ProjectController =
        ProjectController(
            find = { Found(command.first(), FoundVia.SETTING) },
            missing = { RagonFinder.notInstalled() },
            newSession = { found, listener ->
                AppServerSession(found, ClientInfo(version = "0"), listener, restart = null, command = command)
                    .also { created.add(it) }
            },
            executor = { queued.addLast(it) },
            onLog = { logs.add(it) },
        ).also { c ->
            controller = c
            c.onMessage = { messages.add(it) }
            c.addObserver(object : ProjectController.Observer { override fun stateChanged(state: RagonState) { states.add(state) } })
        }

    @BeforeTest fun reset() { queued.clear(); created.clear(); states.clear(); logs.clear(); messages.clear(); controller = null }
    @AfterTest fun tearDown() { controller?.dispose(); created.forEach { it.stop() } }

    private fun awaitUntil(what: String, ms: Long = 20_000, condition: () -> Boolean) {
        val end = System.nanoTime() + ms * 1_000_000
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    @Test fun aChildThatExitsAtOnceWithoutARestartPolicyEndsFailedAndLogsItsCode() {
        val marker = Files.createTempFile("ragon-die", ".marker").toFile().also { it.delete() }
        try {
            val c = make(standIn("die-first", marker.path))
            c.ensureStarted(); queued.removeFirst().run()
            awaitUntil("failed") { c.state is RagonState.Failed }
            awaitUntil("the exit line") { logs.any { it == "ragon app-server exited with code 3" } }
            assertTrue(c.state !is RagonState.Ready, "a child that never answers is never Ready")
            assertTrue(states.none { it is RagonState.Ready })
        } finally { marker.delete() }
    }

    @Test fun diagnosticsAndStderrLinesGoToTheLogAndNotToThePanel() {
        val c = make(standIn("chatty"))
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("ready") { c.state is RagonState.Ready }
        awaitUntil("the three lines") {
            logs.containsAll(listOf("waiting for the model server", "not json at all", "bridge says hello"))
        }
        assertTrue(messages.none { it.containsKey(DIAGNOSTIC) }, "a bridge diagnostic is not a protocol message")
    }

    @Test fun anAppServerNotificationReachesThePanelButTheInitializeAnswerDoesNot() {
        val c = make(standIn("normal"))
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("the notification") { messages.any { it["method"] == "stand-in/initialized-seen" } }
        assertTrue(messages.none { it["id"] != null && it["method"] == null }, "the session's own answer is consumed, not forwarded")
    }

    @Test fun theLiveSessionIsAbsentBetweenARestartAndItsStartAndAbsentAfterDispose() {
        val c = make(standIn("normal"))
        assertNull(c.currentSession())
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("ready") { c.state is RagonState.Ready }
        val first = assertNotNull(c.currentSession())
        c.restart()
        assertNull(c.currentSession(), "the old child is gone as soon as the restart is asked for")
        queued.removeFirst().run()
        awaitUntil("the second ready") { c.state is RagonState.Ready && c.currentSession() != null }
        assertNotSame(first, c.currentSession())
        c.dispose()
        assertNull(c.currentSession())
    }

    @Test fun anObserverThatWasRemovedHearsNothingMoreAndNothingIsShownAfterDispose() {
        val c = make(standIn("normal"))
        val late = CopyOnWriteArrayList<RagonState>()
        val observer = object : ProjectController.Observer { override fun stateChanged(state: RagonState) { late.add(state) } }
        c.addObserver(observer)
        c.removeObserver(observer)
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("ready") { c.state is RagonState.Ready }
        assertTrue(late.isEmpty())
        c.dispose()
        val seen = states.size
        val before = c.state
        Thread.sleep(150)
        assertEquals(seen, states.size, "no state change after the project closed")
        assertEquals(before, c.state)
    }
}
