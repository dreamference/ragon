package ai.dreamference.ragon.ide

import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.LockSupport

private const val LIMIT_SECONDS = 5L

/** How often a stop that did not take is asked for again. */
private const val STOPS = 5
private val onWindows = java.io.File.separatorChar == '\\'

/**
 * Ends `root` and everything it started, found by their parent relation from its process id, never by a name.
 * The tree may still change meanwhile, so what is found is kept from starting more before the next look, until two
 * looks in a row find nothing new. `listed` is called after each look; the tests let the tree change there. `stop`
 * keeps the processes with these ids from starting others and says whether it did so for all of them.
 *
 * Not found: what a process started that had itself ended before the first look. No list of processes connects it to
 * `root` any more.
 */
internal fun endTree(
    root: ProcessHandle,
    stop: (List<Long>, Long) -> Boolean = ::stopAll,
    listed: () -> Unit = {},
) {
    val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(LIMIT_SECONDS)
    val found = linkedSetOf(root)
    try {
        // Snapshot while the wrapper is still alive and the parent chain is intact.
        if (onWindows && isItself(root)) found += root.descendants().toList()
        var held = hold(found, end, stop)
        var stops = 1
        var quiet = 0
        while (quiet < 2 && System.nanoTime() < end) {
            val more = found.filter(::isItself).flatMap { it.descendants().toList() }.filter { it !in found }.distinct()
            listed()
            found += more
            val again = !held && stops < STOPS
            if (again) stops += 1
            if (again) held = hold(found, end, stop) else if (more.isNotEmpty()) held = hold(more, end, stop) && held
            // What was not stopped may have started something after this look.
            quiet = if (more.isEmpty() && held) quiet + 1 else 0
            if (more.isEmpty() && !held && !again) {
                val left = end - System.nanoTime()
                if (left > 0) LockSupport.parkNanos(minOf(left, TimeUnit.MILLISECONDS.toNanos(10)))
            }
        }
    } finally {
        found.forEach { it.destroyForcibly() }
    }
}

/** Whether the process id still means this process, or none: a later one with the same id has a tree of its own. */
private fun isItself(process: ProcessHandle): Boolean = ProcessHandle.of(process.pid()).map { it == process }.orElse(true)

/**
 * Keeps these processes from starting others, and says whether it did. Windows remembers the parent of a process also
 * when the parent has ended, so there they are ended at once. Elsewhere a child of an ended process gets another parent
 * and is lost to the next look, so there they are stopped first.
 */
private fun hold(processes: Collection<ProcessHandle>, end: Long, stop: (List<Long>, Long) -> Boolean): Boolean {
    val alive = processes.filter { it.isAlive }
    if (alive.isEmpty()) return true
    if (System.nanoTime() >= end) return false
    if (!onWindows) return stop(alive.map { it.pid() }, end)
    alive.forEach { it.destroyForcibly() }
    awaitEnd(alive, minOf(end, System.nanoTime() + TimeUnit.SECONDS.toNanos(1)))
    return alive.none { it.isAlive }
}

/** Waits until these processes have ended, for all of them together no longer than until `end` (of `nanoTime`). */
internal fun awaitEnd(processes: Collection<ProcessHandle>, end: Long) = processes.forEach {
    val left = end - System.nanoTime()
    if (left > 0) runCatching { it.onExit().get(left, TimeUnit.NANOSECONDS) }
}

/** By the shell's own `kill`: the JVM can only end a process. Each by itself, for bash is content with one of many. */
private fun stopAll(ids: List<Long>, end: Long): Boolean {
    val each = "all=0; for id; do kill -STOP \"\$id\" 2>/dev/null || all=1; done; exit \$all"
    return runCatching {
        val asked = ProcessBuilder(listOf("/bin/sh", "-c", each, "sh") + ids.map { it.toString() }).start()
        try {
            val left = end - System.nanoTime()
            val ended = left > 0 && asked.waitFor(minOf(left, TimeUnit.SECONDS.toNanos(1)), TimeUnit.NANOSECONDS)
            ended && asked.exitValue() == 0
        } finally {
            if (asked.isAlive) asked.destroyForcibly()
        }
    }.getOrDefault(false)
}
