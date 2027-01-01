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
     * `changes`: how often the tree is given the time to grow right after it was listed. What it starts there is in no
     * list yet, and once its parent has ended, nothing but this test knows that it belongs to the tree.
     */
    private fun leaves(changes: Int): List<Long> {
        val dir = Files.createTempDirectory("ragon-tree").toFile()
        val child = ProcessBuilder(script(dir)).start()
        val root = child.toHandle()
        val seen = LinkedHashSet<ProcessHandle>()
        try {
            assertTrue(waitFor(20) { seen.addAll(root.descendants().toList()); seen.isNotEmpty() }, "the script started nothing")
            var left = changes
            endTree(root) {
                if (left-- > 0) {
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

    @Test fun aTreeThatStaysAsItIsEnds() = assertEquals(emptyList(), leaves(0))

    @Test fun whatIsStartedAfterTheTreeWasListedEndsToo() = assertEquals(emptyList(), leaves(1))

    /** Ends within its limit also when nothing in the tree is left to end. */
    @Test fun aTreeThatHasEndedIsNoFault() {
        val child = ProcessBuilder(if (windows) listOf("cmd.exe", "/c", "exit") else listOf("true")).start()
        assertTrue(child.waitFor(20, TimeUnit.SECONDS))
        val started = System.nanoTime()
        endTree(child.toHandle())
        assertTrue(System.nanoTime() - started < TimeUnit.SECONDS.toNanos(10))
    }
}
