package ai.dreamference.ragon.ide

import java.util.concurrent.TimeUnit

private const val LIMIT_SECONDS = 5L
private val onWindows = java.io.File.separatorChar == '\\'

/**
 * Ends `root` and everything it started, found by their parent relation from its process id, never by a name.
 * The tree may still change meanwhile, so what is found is kept from starting more before the next look, until two
 * looks in a row find nothing new. `listed` is called after each look; the tests let the tree change there.
 */
internal fun endTree(root: ProcessHandle, listed: () -> Unit = {}) {
    val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(LIMIT_SECONDS)
    val found = linkedSetOf(root)
    try {
        hold(found)
        var quiet = 0
        while (quiet < 2 && System.nanoTime() < end) {
            val more = found.filter(::isItself).flatMap { it.descendants().toList() }.filter { it !in found }.distinct()
            listed()
            quiet = if (more.isEmpty()) quiet + 1 else 0
            found += more
            if (more.isNotEmpty()) hold(more)
        }
    } finally {
        found.forEach { it.destroyForcibly() }
    }
}

/** Whether the process id still means this process, or none: a later one with the same id has a tree of its own. */
private fun isItself(process: ProcessHandle): Boolean = ProcessHandle.of(process.pid()).map { it == process }.orElse(true)

/**
 * Keeps these processes from starting others. Windows remembers the parent of a process also when the parent has ended,
 * so there they are ended at once. Elsewhere a child of an ended process gets another parent and is lost to the next
 * look, so there they are stopped first (by the shell's own `kill`: the JVM can only end a process).
 */
private fun hold(processes: Collection<ProcessHandle>) {
    if (onWindows) {
        processes.forEach { it.destroyForcibly() }
        processes.forEach { runCatching { it.onExit().get(1, TimeUnit.SECONDS) } }
        return
    }
    val stop = listOf("/bin/sh", "-c", "kill -STOP \"\$@\" 2>/dev/null", "sh") + processes.map { it.pid().toString() }
    runCatching {
        val asked = ProcessBuilder(stop).start()
        if (!asked.waitFor(1, TimeUnit.SECONDS)) asked.destroyForcibly()
    }
}
