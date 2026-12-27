package ai.dreamference.ragon.ide

import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class ChildProcessTest {
    private class Recorder : ChildEvents {
        val stderr = CopyOnWriteArrayList<String>()
        val exits = CopyOnWriteArrayList<Int?>()
        var started = 0
        override fun line(line: String, generation: Int) {}
        override fun stderr(line: String) { stderr += line }
        override fun exit(code: Int?) { exits += code }
        override fun started(generation: Int) { started += 1 }
    }

    @Test fun restartDelayDoublesAndStopsAtTheCap() {
        val p = RestartPolicy(max = 5, delayMs = 500, maxDelayMs = 8_000)
        assertEquals(listOf(500L, 1_000L, 2_000L, 4_000L, 8_000L, 8_000L), (1..6).map { p.delay(it) })
    }

    @Test fun restartDelayWithoutACapStopsAtSixteenTimesTheBase() {
        val p = RestartPolicy(max = 5, delayMs = 10)
        assertEquals(listOf(10L, 20L, 40L, 80L, 160L, 160L), (1..6).map { p.delay(it) })
    }

    @Test fun restartDelayDoesNotOverflowForHugeAttemptNumbers() {
        val p = RestartPolicy(max = 5, delayMs = 500, maxDelayMs = 8_000)
        assertEquals(8_000L, p.delay(1_000))
        assertEquals(500L, p.delay(0))
    }

    @Test fun childEnvironmentSetsJsonLogsAndKeepsAnExplicitRustLog() {
        val base = childEnvironment(mapOf("PATH" to "/bin"))
        assertEquals("json", base["LOG_FORMAT"])
        assertEquals("warn", base["RUST_LOG"])
        assertEquals("/bin", base["PATH"])
        assertEquals("debug", childEnvironment(mapOf("RUST_LOG" to "debug"))["RUST_LOG"])
        assertEquals("json", childEnvironment(mapOf("LOG_FORMAT" to "text"))["LOG_FORMAT"])
    }

    @Test fun aMessageIsOneJsonLineEndingInANewline() {
        val line = encodeLine(obj("id" to 1L, "method" to "a\nb"))
        assertEquals("{\"id\":1,\"method\":\"a\\nb\"}\n", line)
        assertEquals(1, line.count { it == '\n' })
    }

    @Test fun refusalCarriesTheMessageUnderTheFailedKey() {
        val r = refusal("no")
        assertEquals("no", r[FAILED])
        assertEquals("__ragonFailed", FAILED)
        assertTrue(isRefusal(r))
    }

    @Test fun isRefusalNeedsAnObjectWithAStringUnderTheKey() {
        assertFalse(isRefusal(null))
        assertFalse(isRefusal("__ragonFailed"))
        assertFalse(isRefusal(obj("id" to 1L)))
        assertFalse(isRefusal(obj(FAILED to 5L)))
        assertTrue(isRefusal(obj("id" to 3L, FAILED to "x")))
    }

    @Test fun writeIsFalseWithoutAChildAndStopWithoutOneReportsNothing() {
        val ev = Recorder()
        val c = ChildProcess(listOf("/nonexistent/ragon-test-binary"), ev)
        assertFalse(c.running)
        assertFalse(c.write(obj("id" to 1L)))
        c.stop()
        assertTrue(ev.exits.isEmpty())
    }

    @Test fun aChildThatCannotBeStartedIsReportedOnStderrAndNeverRunning() {
        val ev = Recorder()
        val c = ChildProcess(listOf("/nonexistent/ragon-test-binary"), ev)
        c.start()
        assertFalse(c.running)
        assertEquals(0, ev.started)
        assertTrue(ev.stderr.single().startsWith("could not start /nonexistent/ragon-test-binary"), ev.stderr.toString())
    }

    @Test fun stopKillsTheChildAndReportsTheExitOnce() {
        val ev = Recorder()
        val c = ChildProcess(listOf("sh", "-c", "cat"), ev)
        c.start()
        assertTrue(c.running)
        assertEquals(1, ev.started)
        assertTrue(c.write(obj("id" to 1L)))
        c.stop()
        assertFalse(c.running)
        assertFalse(c.write(obj("id" to 2L)))
        Thread.sleep(300)
        assertEquals(listOf<Int?>(null), ev.exits.toList())
    }

    /**
     * A script stands where `ragon` is configured (a `.cmd` on Windows): what it started is ended with it. `script`
     * prints the number of the program it starts, which would otherwise run for ten minutes.
     */
    private fun endsWhatItStarted(script: String, end: (ChildProcess) -> Unit) {
        val lines = LinkedBlockingQueue<String>()
        val ev = object : ChildEvents {
            override fun line(line: String, generation: Int) { lines.add(line) }
            override fun stderr(line: String) {}
            override fun exit(code: Int?) {}
        }
        val c = ChildProcess(listOf("sh", "-c", script), ev)
        var started: ProcessHandle? = null
        try {
            c.start()
            val pid = assertNotNull(lines.poll(20, TimeUnit.SECONDS), "the number of what was started").trim().toLong()
            started = ProcessHandle.of(pid).orElse(null)
            val handle = assertNotNull(started)
            end(c)
            handle.onExit().get(20, TimeUnit.SECONDS)
        } finally {
            c.stop()
            started?.destroyForcibly()
        }
    }

    @Test fun stopEndsWhatTheChildStarted() = endsWhatItStarted("sleep 600 & echo \$!; wait") { it.stop() }

    /** More than 32 MiB without a newline: the plug-in ends the child, and with it what the child started. */
    @Test fun theFrameLimitEndsWhatTheChildStarted() =
        endsWhatItStarted("sleep 600 & echo \$!; head -c 40000000 /dev/zero; wait") {}
}
