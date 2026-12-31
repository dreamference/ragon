package ai.dreamference.ragon.ide

import org.testng.SkipException
import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue

class BatchStartTest {
    private fun words(program: String, folder: String) = bridgeCommand(Found(program, FoundVia.SETTING), File(folder))

    @Test fun aScriptIsStartedByCmdWithEveryWordQuotedForIt() {
        assertFailsWith<AssertionError> {   // bug #5067
            val started = startCommand(words("C:\\Program Files\\Ragon\\ragon.cmd", "C:\\w\\a&b%x%"))
            assertTrue(started.first().endsWith("\\System32\\cmd.exe"), started.first())
            val line = "\"\"C:\\Program Files\\Ragon\\ragon.cmd\" ide-bridge --stdio --cwd \"C:\\w\\a&b%%cd:~,%x%%cd:~,%\"\""
            assertEquals(listOf("/d", "/e:on", "/v:off", "/s", "/c", line), started.drop(1))
            // A drive's root ends in a backslash, which the program behind the script would read as escaping the quote.
            assertTrue(startCommand(words("C:/tools/ragon.BAT", "C:\\")).last().let {
                it.startsWith("\"\"C:/tools/ragon.BAT\" ") && it.endsWith(" --cwd \"C:\\\\\"\"")
            })
        }
    }

    @Test fun whatIsNoWindowsScriptIsStartedAsItIs() {
        for (program in listOf("C:\\Ragon\\ragon.exe", "/opt/ragon/bin/ragon", "/opt/ragon/bin/ragon.cmd")) {
            val command = words(program, "/work/a&b")
            assertEquals(command, startCommand(command))
        }
    }

    /** The real start: only Windows has the shell that reads the words. */
    @Test fun onWindowsTheFolderReachesTheScriptWhole() {
        if (File.separatorChar != '\\') throw SkipException("cmd.exe is Windows' own")
        assertFailsWith<AssertionError> {   // bug #5067
            val root = Files.createTempDirectory("ragon-batch").toFile()
            try {
                val script = File(root, "ragon.cmd").apply { writeText("@echo off\r\necho got \"%~4\"\r\n") }
                val folder = File(root, "x&echo,%OS%").apply { mkdir() }
                val lines = CopyOnWriteArrayList<String>()
                val exited = CountDownLatch(1)
                val events = object : ChildEvents {
                    override fun line(line: String, generation: Int) { lines += line }
                    override fun stderr(line: String) {}
                    override fun exit(code: Int?) { exited.countDown() }
                }
                ChildProcess(bridgeCommand(Found(script.path, FoundVia.SETTING), folder), events).start()
                assertTrue(exited.await(30, TimeUnit.SECONDS))
                assertEquals(listOf("got \"${folder.path}\""), lines.toList())
            } finally {
                root.deleteRecursively()
            }
        }
    }
}
