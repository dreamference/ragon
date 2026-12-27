package ai.dreamference.ragon.ide

import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStreamWriter
import java.io.Writer
import java.util.concurrent.atomic.AtomicInteger

/** The wait before restart number `attempt` (1-based): `delayMs` doubled each time, capped. */
data class RestartPolicy(val max: Int, val delayMs: Long, val maxDelayMs: Long? = null, val stableMs: Long = 30_000) {
    fun delay(attempt: Int): Long {
        val cap = maxDelayMs ?: (delayMs * 16)
        val factor = 1L shl (maxOf(0, attempt - 1)).coerceAtMost(30)
        return minOf(cap, delayMs * factor)
    }
}

val DEFAULT_RESTART = RestartPolicy(max = 5, delayMs = 500, maxDelayMs = 8_000)

/** What the child tells its owner. Called from reader threads. */
interface ChildEvents {
    /** One line of the child's stdout: the protocol, one JSON object. */
    fun line(line: String, generation: Int)
    /** One line of the child's stderr: the launcher's own messages (the wait for a model server). */
    fun stderr(line: String)
    /** The child is gone, by itself or by `stop`; `code` is null when it never started or was killed. */
    fun exit(code: Int?)
    fun restarting(attempt: Int, delayMs: Long) {}
    /** A child was started (the first, or a restart). Called after it is running and writable. */
    fun started(generation: Int) {}
}

/** The child's environment: log settings as the desktop app sets them. */
fun childEnvironment(env: Map<String, String> = System.getenv()): Map<String, String> =
    env + mapOf("LOG_FORMAT" to "json", "RUST_LOG" to (env["RUST_LOG"] ?: "warn"))

/** One message as the protocol carries it: JSON, one line, a newline after. */
fun encodeLine(message: Any?): String = Json.stringify(message) + "\n"

/** A script cmd.exe runs, named as Windows names a file in full: with its drive or on a share. Windows drops a dot or space at a name's end. */
private fun isWindowsScript(file: String): Boolean {
    // Windows takes either slash in a share's name; elsewhere a path that starts with `//` is this system's own.
    val share = if (java.io.File.separatorChar == '\\') "[\\\\/]{2}" else "\\\\\\\\"
    return Regex("^(?:[A-Za-z]:|$share)").containsMatchIn(file) && file.trimEnd('.', ' ').let { it.endsWith(".cmd", ignoreCase = true) || it.endsWith(".bat", ignoreCase = true) }
}

/**
 * One word quoted for cmd.exe, as `quoteForCmd` of `desktop/shared/programs.ts` does it: each `%` is followed by an empty
 * part of `%cd%`, so that no variable's name stands between two of them; backslashes before a quote count double.
 * A word with a line break is refused: cmd.exe's line ends there, whatever the quotes.
 */
private fun quoteForCmd(word: String): String {
    require('\r' !in word && '\n' !in word) { "Text with a line break cannot be given to a script (.cmd or .bat) on Windows." }
    if (Regex("[A-Za-z0-9_./:=@,+-]+").matches(word)) return word
    val inside = word.replace(Regex("(\\\\*)\""), "\$1\$1\"\"").replace(Regex("\\\\+$"), "\$0\$0").replace("%", "%%cd:~,%")
    return "\"$inside\""
}

/**
 * The words `ProcessBuilder` is given to start `command`. For a script it would start cmd.exe by itself and quote a word
 * for its spaces only, so cmd.exe is named here and handed one line with every word quoted for it.
 */
fun startCommand(command: List<String>): List<String> {
    val file = command.first()
    if (!isWindowsScript(file)) return command
    val root = System.getenv("SystemRoot")?.takeIf { Regex("^[A-Za-z]:[\\\\/]").containsMatchIn(it) } ?: "C:\\Windows"
    // Unquoted, a `/` in the program's own name could be read as a switch.
    val program = quoteForCmd(file).let { if (it.startsWith('"')) it else "\"$it\"" }
    val line = (listOf(program) + command.drop(1).map(::quoteForCmd)).joinToString(" ")
    // `/e:on`: the `%cd:~,%` needs command extensions, which a computer may have off. `/s` takes off the outer quotes only.
    return listOf("$root\\System32\\cmd.exe", "/d", "/e:on", "/v:off", "/s", "/c", "\"$line\"")
}

/**
 * The process half of the connection to `ragon app-server`, as `desktop/shared/server.ts` does it:
 * spawn the child, frame its stdout as JSON lines, write JSON lines to its stdin, and, when asked,
 * start it again after an unexpected exit. It does not decide what may be sent: the policy filter does.
 */
class ChildProcess(
    private val command: List<String>,
    private val events: ChildEvents,
    private val env: Map<String, String>? = null,
    private val cwd: java.io.File? = null,
    private val restart: RestartPolicy? = null,
    private val now: () -> Long = System::currentTimeMillis,
) {
    private val lock = Any()
    private var process: Process? = null
    private var writer: Writer? = null
    private var stopped = true
    private var attempts = 0
    private var startedAt = 0L
    private var generation = 0
    private val threads = AtomicInteger()

    val running: Boolean get() = synchronized(lock) { process != null }

    fun start() {
        synchronized(lock) {
            if (process != null) return
            stopped = false
            spawnNow()
        }
    }

    private fun spawnNow() {
        val gen = ++generation
        startedAt = now()
        val builder = ProcessBuilder()
        cwd?.let { builder.directory(it) }
        env?.let { builder.environment().apply { clear(); putAll(it) } }
        val child = try {
            builder.command(startCommand(command)).start()
        } catch (e: Exception) {
            events.stderr(Messages.text("couldNotStart", "command" to command.first(), "message" to e.message.toString()))
            scheduleAfterExit(null, gen)
            return
        }
        process = child
        writer = OutputStreamWriter(child.outputStream, Charsets.UTF_8)
        startedAt = now()
        events.started(gen)
        pump(child.inputStream, gen) { events.line(it, gen) }
        pump(child.errorStream, gen) { events.stderr(it) }
        Thread({
            val code = child.waitFor()
            // The readers drain what the child flushed before it went; give them a moment, then report the exit.
            gone(child, code, gen)
        }, "ragon-child-wait-${threads.incrementAndGet()}").apply { isDaemon = true }.start()
    }

    private fun pump(stream: java.io.InputStream, gen: Int, sink: (String) -> Unit) {
        Thread({
            try {
                val complete = stream.use { input ->
                    readFrames(input, 32 * 1024 * 1024) { line ->
                        if (line.isNotBlank() && synchronized(lock) { generation == gen }) sink(line)
                    }
                }
                if (!complete) {
                    val failed = synchronized(lock) { process.takeIf { generation == gen } }
                    failed?.let(::end)
                    if (failed != null) events.stderr(Messages.text("frameLimit"))
                }
            } catch (_: java.io.IOException) {
                // The pipe closed under a stopped child.
            }
        }, "ragon-child-read-${threads.incrementAndGet()}").apply { isDaemon = true }.start()
    }

    private fun gone(child: Process, code: Int?, gen: Int) {
        // Let the stdout reader finish the last lines before `exit` is told.
        Thread.sleep(50)
        synchronized(lock) {
            if (process !== child) return
            process = null
            writer = null
        }
        events.exit(code)
        scheduleAfterExit(code, gen)
    }

    private fun scheduleAfterExit(@Suppress("UNUSED_PARAMETER") code: Int?, gen: Int) {
        val policy = restart ?: return
        val delay: Long
        val attempt: Int
        synchronized(lock) {
            if (stopped || generation != gen) return
            if (now() - startedAt >= policy.stableMs) attempts = 0
            if (attempts >= policy.max) return
            attempts += 1
            attempt = attempts
            delay = policy.delay(attempts)
        }
        events.restarting(attempt, delay)
        Thread({
            Thread.sleep(delay)
            synchronized(lock) { if (!stopped && process == null && generation == gen) spawnNow() }
        }, "ragon-child-restart").apply { isDaemon = true }.start()
    }

    /** Writes one JSON line to the child's stdin; false when there is no child to take it. */
    val currentGeneration: Int get() = synchronized(lock) { generation }

    fun write(message: Any?, expectedGeneration: Int? = null): Boolean {
        val w = synchronized(lock) { writer.takeIf { expectedGeneration == null || generation == expectedGeneration } } ?: return false
        return try {
            val frame = encodeLine(message)
            if (frame.length > 8 * 1024 * 1024 || frame.toByteArray(Charsets.UTF_8).size > 8 * 1024 * 1024) return false
            synchronized(w) { w.write(frame); w.flush() }
            true
        } catch (_: java.io.IOException) {
            false
        }
    }

    /** Kills the child and what it started, and cancels a pending restart; `exit` is reported once. */
    fun stop() {
        val child: Process?
        synchronized(lock) {
            stopped = true
            generation += 1
            child = process
            process = null
            writer = null
        }
        if (child == null) return
        end(child)
        events.exit(null)
    }

    /**
     * Ends the child and everything it started, found by their parent relation from its process id, never by a name. A
     * configured `ragon` may be a script (`.cmd` on Windows): ending only its shell would leave what the shell started.
     */
    private fun end(child: Process) {
        // Listed before the child goes: afterwards what it started has another parent, or none that can be followed.
        val started = child.toHandle().descendants().toList()
        child.destroyForcibly()
        for (handle in started) {
            val more = handle.descendants().toList()
            handle.destroyForcibly()
            more.forEach { it.destroyForcibly() }
        }
    }
}


/** Deliver whole frames only. Bytes after an oversized fragment cannot become a separate message. */
internal fun readFrames(input: InputStream, limit: Int, deliver: (String) -> Unit): Boolean {
    val bytes = ByteArray(8192)
    val line = ByteArrayOutputStream()
    while (true) {
        val n = input.read(bytes)
        if (n < 0) break
        var start = 0
        for (i in 0 until n) {
            if (bytes[i] != 10.toByte()) continue
            if (i - start > limit - line.size()) return false
            line.write(bytes, start, i - start)
            deliver(line.toString(Charsets.UTF_8).removeSuffix("\r"))
            line.reset()
            start = i + 1
        }
        if (n - start > limit - line.size()) return false
        line.write(bytes, start, n - start)
    }
    if (line.size() > 0) deliver(line.toString(Charsets.UTF_8))
    return true
}
