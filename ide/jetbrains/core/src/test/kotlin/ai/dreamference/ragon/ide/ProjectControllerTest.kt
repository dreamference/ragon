package ai.dreamference.ragon.ide

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** The start logic of a project window against a stand-in server and a hand-run executor: no IDE. */
class ProjectControllerTest {
    private val queued = ArrayDeque<Runnable>()
    private val created = CopyOnWriteArrayList<AppServerSession>()
    private val states = CopyOnWriteArrayList<RagonState>()
    private var controller: ProjectController? = null

    private fun java() = File(System.getProperty("java.home"), "bin/java").path
    private fun standIn(vararg extra: String) =
        listOf(java(), "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", "normal") + extra

    private fun make(command: List<String>, restart: RestartPolicy? = null): ProjectController =
        ProjectController(
            find = { Found(command.first(), FoundVia.SETTING) },
            missing = { RagonFinder.notInstalled() },
            newSession = { found, listener ->
                AppServerSession(found, ClientInfo(version = "0"), listener, { PlainPrompts() }, restart = restart, command = command)
                    .also { created.add(it) }
            },
            executor = { queued.addLast(it) },
        ).also { c -> controller = c; c.addObserver(object : ProjectController.Observer { override fun stateChanged(state: RagonState) { states.add(state) } }) }

    @BeforeTest fun reset() { queued.clear(); created.clear(); states.clear(); controller = null }
    @AfterTest fun tearDown() { controller?.dispose(); created.forEach { it.stop() } }

    private fun awaitUntil(what: String, ms: Long = 20_000, condition: () -> Boolean) {
        val end = System.nanoTime() + ms * 1_000_000
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    @Test fun aRestartBeforeAQueuedStartRunsLeavesOneChild() {
        val c = make(standIn())
        c.ensureStarted()
        c.restart()
        c.ensureStarted()
        assertEquals(3, queued.size)
        while (queued.isNotEmpty()) queued.removeFirst().run()
        assertEquals(1, created.size, "only the last reservation may build a session")
        awaitUntil("ready") { c.state is RagonState.Ready }
        assertEquals(1, created.count { it.running })
    }

    @Test fun aRestartStopsTheRunningChildAndTheOldStartsAnswerIsIgnored() {
        val c = make(standIn())
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("ready") { c.state is RagonState.Ready }
        val first = created.single()
        c.restart(); queued.removeFirst().run()
        awaitUntil("the second child") { created.size == 2 && created[1].running }
        assertFalse(first.running)
        assertEquals(1, created.count { it.running })
    }

    @Test fun theProjectClosingBeforeAQueuedStartRunsStartsNothing() {
        val c = make(standIn())
        c.ensureStarted()
        c.dispose()
        queued.removeFirst().run()
        assertTrue(created.isEmpty(), "no session may be built after dispose")
        assertEquals(RagonState.Idle, c.state)
        c.restart()
        assertTrue(queued.isEmpty(), "a disposed controller takes no new start")
        c.ensureStarted()
        assertTrue(queued.isEmpty())
    }

    @Test fun theProjectClosingWhileTheChildIsStartingStopsIt() {
        val c = make(standIn())
        c.ensureStarted(); queued.removeFirst().run()
        awaitUntil("ready") { c.state is RagonState.Ready }
        c.dispose()
        assertFalse(created.single().running)
    }

    @Test fun aFailedFirstLaunchFollowedByASuccessfulRetryIsInitializedAndReady() {
        val dir = Files.createTempDirectory("ragon-late").toFile()
        val script = File(dir, "ragon-late.sh")
        try {
            val c = make(listOf(script.path), restart = RestartPolicy(max = 50, delayMs = 20, maxDelayMs = 40))
            c.ensureStarted(); queued.removeFirst().run()
            awaitUntil("the failed launch") { c.state is RagonState.Failed }
            // The binary appears: the next spawn is the first to succeed, and nobody calls handshake for it.
            script.writeText("#!/bin/sh\nexec '${java()}' -cp '${System.getProperty("java.class.path")}' ai.dreamference.ragon.ide.StandInServer normal\n")
            script.setExecutable(true)
            awaitUntil("ready after the retry") { c.state is RagonState.Ready }
            assertEquals("stand-in", (c.state as RagonState.Ready).server)
        } finally {
            controller?.dispose(); dir.deleteRecursively()
        }
    }
}
