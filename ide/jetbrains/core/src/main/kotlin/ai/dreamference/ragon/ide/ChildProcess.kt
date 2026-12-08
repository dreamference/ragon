package ai.dreamference.ragon.ide

import java.io.BufferedReader
import java.io.InputStreamReader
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
    fun line(line: String)
    /** One line of the child's stderr: the launcher's own messages (the wait for a model server). */
    fun stderr(line: String)
    /** The child is gone, by itself or by `stop`; `code` is null when it never started or was killed. */
    fun exit(code: Int?)
    fun restarting(attempt: Int, delayMs: Long) {}
    /** A child was started (the first, or a restart). Called after it is running and writable. */
    fun started() {}
    /** A spawn attempt threw (the binary is missing or not executable); a later success is then a restart, not the first start. */
    fun spawnFailed() {}
}

/** The child's environment: log settings as the desktop app sets them. */
fun childEnvironment(env: Map<String, String> = System.getenv()): Map<String, String> =
    env + mapOf("LOG_FORMAT" to "json", "RUST_LOG" to (env["RUST_LOG"] ?: "warn"))

/** One message as the protocol carries it: JSON, one line, a newline after. */
fun encodeLine(message: Any?): String = Json.stringify(message) + "\n"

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
        val builder = ProcessBuilder(command)
        cwd?.let { builder.directory(it) }
        env?.let { builder.environment().apply { clear(); putAll(it) } }
        val child = try {
            builder.start()
        } catch (e: Exception) {
            events.stderr("could not start ${command.first()}: ${e.message}")
            events.spawnFailed()
            scheduleAfterExit(null, gen)
            return
        }
        process = child
        writer = OutputStreamWriter(child.outputStream, Charsets.UTF_8)
        startedAt = now()
        events.started()
        pump(child.inputStream, gen) { events.line(it) }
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
                BufferedReader(InputStreamReader(stream, Charsets.UTF_8)).use { reader ->
                    while (true) {
                        val line = reader.readLine() ?: break
                        if (line.isNotBlank()) {
                            val live = synchronized(lock) { generation == gen }
                            if (live) sink(line)
                        }
                    }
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
    fun write(message: Any?): Boolean {
        val w = synchronized(lock) { writer } ?: return false
        return try {
            synchronized(w) { w.write(encodeLine(message)); w.flush() }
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
