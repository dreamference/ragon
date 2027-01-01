package ai.dreamference.ragon.ide

/**
 * Ends `root` and everything it started, found by their parent relation from its process id, never by a name.
 * `listed` is called each time the processes have been listed; the tests let the tree change there.
 */
internal fun endTree(root: ProcessHandle, listed: () -> Unit = {}) {
    // Listed before the child goes: afterwards what it started has another parent, or none that can be followed.
    val started = root.descendants().toList()
    listed()
    root.destroyForcibly()
    for (handle in started) {
        val more = handle.descendants().toList()
        handle.destroyForcibly()
        more.forEach { it.destroyForcibly() }
    }
}
