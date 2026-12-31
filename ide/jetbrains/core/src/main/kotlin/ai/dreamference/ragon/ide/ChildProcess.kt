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

/** The words `ProcessBuilder` is given to start `command`. */
fun startCommand(command: List<String>): List<String> = command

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
                    failed?.destroyForcibly()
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

    /** Kills the child and cancels a pending restart; `exit` is reported once. */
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
        child.destroyForcibly()
        events.exit(null)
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
