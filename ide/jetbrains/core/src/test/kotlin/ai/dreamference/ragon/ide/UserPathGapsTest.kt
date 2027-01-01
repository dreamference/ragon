package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertIs
import kotlin.test.assertTrue

/**
 * What the user is told when something goes wrong, against a stand-in bridge. A test with
 * `assertFailsWith<AssertionError>` is a strict expected failure: it holds a fault of today's code
 * (tracker #6839), and turns red when the fault is fixed, so that the mark is then removed.
 */
class UserPathGapsTest {
    private val initialized = CopyOnWriteArrayList<Map<String, Any?>>()
    private val sessions = CopyOnWriteArrayList<AppServerSession>()
    private var controller: ProjectController? = null

    private val listener = object : SessionListener {
        override fun message(message: Map<String, Any?>, generation: Int) {}
        override fun diagnostic(text: String) {}
        override fun exited(code: Int?) {}
        override fun initialized(answer: Map<String, Any?>) { initialized.add(answer) }
    }

    @AfterTest fun tearDown() {
        controller?.dispose(); sessions.forEach { it.stop() }
        controller = null; sessions.clear(); initialized.clear()
    }

    private fun awaitUntil(what: String, condition: () -> Boolean) {
        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    private val java = File(System.getProperty("java.home"), "bin/java").path
    private fun standIn(mode: String) =
        listOf(java, "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", mode)

    /** What the panel is given when the app-server answers a send with an error. */
    private fun refusedSend(mode: String): String {
        val session = AppServerSession(Found(java, FoundVia.SETTING), ClientInfo(version = "0"), listener, restart = null, command = standIn(mode))
        sessions.add(session)
        session.start()
        awaitUntil("initialize") { initialized.isNotEmpty() }
        val answer = Conversation(session, session.approvalGeneration!!).submit("hello", null)
        assertTrue(answer != null && isRefusal(answer), "the send was not refused: $answer")
        return answer[FAILED] as String
    }

    @Test fun theServersReasonForNotStartingTheConversationReachesTheUser() {
        val told = refusedSend("error-thread")
        // Fault: Composer.submit drops `error.message` of `thread/start` and says only "could not start the conversation".
        assertFailsWith<AssertionError>("fixed: remove the expected-failure mark") {
            assertTrue(StandInServer.SERVER_REASON in told, told)
        }
    }

    @Test fun theServersReasonForRefusingAMessageReachesTheUser() {
        val told = refusedSend("error-turn")
        // Fault: Composer.submit drops `error.message` of `turn/start` and says only "Ragon refused the message".
        assertFailsWith<AssertionError>("fixed: remove the expected-failure mark") {
            assertTrue(StandInServer.SERVER_REASON in told, told)
        }
    }

    @Test fun anAppServerThatKeepsDyingIsNotSaidToBeRestartingForEver() {
        val log = CopyOnWriteArrayList<String>()
        val command = standIn("die")
        val c = ProjectController(
            find = { Found(java, FoundVia.SETTING) },
            missing = { RagonFinder.notInstalled() },
            newSession = { found, listener ->
                AppServerSession(found, ClientInfo(version = "0"), listener, restart = RestartPolicy(max = 2, delayMs = 20), command = command)
                    .also { sessions.add(it) }
            },
            executor = { it.run() },
            onLog = { log.add(it) },
        )
        controller = c
        c.ensureStarted()
        val exited = Messages.text("appServerExitedWithCode", "code" to "3")
        awaitUntil("the first start and both restarts") { log.count { it == exited } == 3 }
        Thread.sleep(1_500)   // far longer than the next delay would be
        assertEquals(3, log.count { it == exited }, "no restart is left")
        val state = assertIs<RagonState.Failed>(c.state)
        // Fault: ChildProcess gives up silently. The window keeps saying it is waiting for a restart, or (when
        // the handshake's failure is told last) that `initialize` got no answer; neither says to press Restart.
        assertFailsWith<AssertionError>("fixed: remove the expected-failure mark") {
            assertTrue(Messages.text("restart") in state.reason, state.reason)
        }
    }
}
