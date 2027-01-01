package ai.dreamference.ragon.ide

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Real processes: a script that starts one program at once and another when it reads a line. */
class ProcessTreeTest {
    private val windows = File.separatorChar == '\\'

    private fun script(dir: File): List<String> {
        if (!windows) return listOf("sh", "-c", "sleep 600 & read -r line; sleep 600 & wait")
        val file = File(dir, "ragon.cmd")
        val program = "\"%SystemRoot%\\System32\\ping.exe\" -n 600 127.0.0.1 > nul"
        file.writeText("@echo off\r\nstart /b \"\" $program\r\nset /p line=\r\nstart /b \"\" $program\r\n$program\r\n")
        return startCommand(listOf(file.path))
    }

    private fun waitFor(seconds: Long, met: () -> Boolean): Boolean {
        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
        while (!met()) {
            if (System.nanoTime() > end) return false
            Thread.sleep(10)
        }
        return true
    }

    /**
     * `changes`: the looks, counted from one, right after which the tree is given the time to grow. What it starts there
     * is in no list yet, and once its parent has ended, nothing but this test knows that it belongs to the tree.
     */
    private fun leaves(vararg changes: Int, end: (ProcessHandle, () -> Unit) -> Unit = { root, listed -> endTree(root, listed = listed) }): List<Long> {
        val dir = Files.createTempDirectory("ragon-tree").toFile()
        val child = ProcessBuilder(script(dir)).start()
        val root = child.toHandle()
        val seen = LinkedHashSet<ProcessHandle>()
        try {
            assertTrue(waitFor(20) { seen.addAll(root.descendants().toList()); seen.isNotEmpty() }, "the script started nothing")
            var look = 0
            end(root) {
                look += 1
                if (look in changes) {
                    val before = root.descendants().toList().toSet()
                    try {
                        child.outputStream.write("go\n".toByteArray())
                        child.outputStream.flush()
                    } catch (_: IOException) {
                        // The script has ended: it starts nothing more.
                    }
                    waitFor(2) { (root.descendants().toList().toSet() - before).also(seen::addAll).isNotEmpty() }
                }
            }
            waitFor(5) { seen.none { it.isAlive } }
            return seen.filter { it.isAlive }.map { it.pid() }
        } finally {
            seen.forEach { it.destroyForcibly() }
            child.destroyForcibly()
            child.waitFor(20, TimeUnit.SECONDS)
            dir.deleteRecursively()
        }
    }

    @Test fun aTreeThatStaysAsItIsEnds() = assertEquals(emptyList(), leaves())

    @Test fun whatIsStartedAfterTheTreeWasListedEndsToo() = assertEquals(emptyList(), leaves(1))

    /** The system may refuse a stop or not get to it: then the tree still runs, and it is stopped again. */
    @Test fun aStopThatDidNotTakeIsAskedForAgain() {
        if (windows) return // There they are ended, not stopped.
        val asked = mutableListOf<List<Long>>()
        val left = leaves(3) { root, listed ->
            endTree(root, { ids, _ ->
                asked += ids
                asked.size > 1 && ProcessBuilder(listOf("kill", "-STOP") + ids.map { it.toString() }).start().waitFor() == 0
            }, listed)
        }
        assertEquals(emptyList(), left)
        assertTrue(asked[1].containsAll(asked[0]), "the first one was not stopped again: $asked")
    }

    /** One that can never be stopped is ended all the same, and soon. */
    @Test fun aStopThatNeverTakesEndsTheTreeAllTheSame() {
        val started = System.nanoTime()
        assertEquals(emptyList(), leaves { root, listed -> endTree(root, { _, _ -> false }, listed) })
        assertTrue(System.nanoTime() - started < TimeUnit.SECONDS.toNanos(20))
    }

    @Test fun anUnstoppedTreeIsStillScannedAfterTheLastRetry() {
        if (windows) return
        var scans = 0
        val left = leaves(8) { root, listed ->
            endTree(root, { _, _ -> false }) {
                scans += 1
                listed()
            }
        }
        assertTrue(scans >= 8, "an unstopped process could still start children after scan $scans")
        assertEquals(emptyList(), left)
    }

    @Test fun everyStopSharesTheDeadlineOfTheOuterCleanup() {
        if (windows) return
        val deadlines = mutableListOf<Long>()
        val left = leaves { root, listed ->
            endTree(root, { _, end ->
                deadlines += end
                false
            }, listed)
        }
        assertEquals(emptyList(), left)
        assertTrue(deadlines.size > 1)
        assertEquals(1, deadlines.distinct().size)
    }

    /** The processes that do not end share one limit: a long list takes no longer than one of them. */
    @Test fun theWaitForManyProcessesHasOneLimit() {
        val sleeper = if (windows) listOf("ping.exe", "-n", "600", "127.0.0.1") else listOf("sleep", "600")
        val running = List(4) { ProcessBuilder(sleeper).redirectOutput(ProcessBuilder.Redirect.DISCARD).start() }
        try {
            val started = System.nanoTime()
            awaitEnd(running.map { it.toHandle() }, started + TimeUnit.MILLISECONDS.toNanos(500))
            assertTrue(System.nanoTime() - started < TimeUnit.MILLISECONDS.toNanos(1500))
        } finally {
            running.forEach { it.destroyForcibly() }
        }
    }

    /** Ends within its limit also when nothing in the tree is left to end. */
    @Test fun aTreeThatHasEndedIsNoFault() {
        val child = ProcessBuilder(if (windows) listOf("cmd.exe", "/c", "exit") else listOf("true")).start()
        assertTrue(child.waitFor(20, TimeUnit.SECONDS))
        val started = System.nanoTime()
        endTree(child.toHandle())
        assertTrue(System.nanoTime() - started < TimeUnit.SECONDS.toNanos(10))
    }
}
