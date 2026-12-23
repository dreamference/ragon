package ai.dreamference.ragon.ide

import java.util.concurrent.CopyOnWriteArrayList

/** What the tool window shows. */
sealed interface RagonState {
    data object Idle : RagonState
    data class MissingBinary(val help: NotInstalled) : RagonState
    data class Starting(val found: Found) : RagonState
    data class Ready(val found: Found, val server: String) : RagonState
    data class Failed(val found: Found?, val reason: String) : RagonState
}

/**
 * One project window's `ragon app-server` child and what the tool window shows of it, with no IDE API
 * so it runs in plain tests. Every start (the first, a restart) is reserved when it is asked for and
 * run later by `executor`: a start that was superseded by a restart, or that finds the project disposed,
 * does nothing, and a child it began is stopped, so at most one child exists and none outlives the project.
 */
class ProjectController(
    private val find: () -> Found?,
    private val missing: () -> NotInstalled,
    private val newSession: (Found, SessionListener) -> AppServerSession,
    private val executor: (Runnable) -> Unit,
    private val onLog: (String) -> Unit = {},
) {
    interface Observer { fun stateChanged(state: RagonState) }

    private val observers = CopyOnWriteArrayList<Observer>()
    private val lock = Any()
    private var generation = 0L
    private var disposed = false
    private var session: AppServerSession? = null
    @Volatile var state: RagonState = RagonState.Idle
        private set

    fun addObserver(observer: Observer) { observers.add(observer) }
    fun removeObserver(observer: Observer) { observers.remove(observer) }

    /** The current child's session, for the sender; null when there is none. */
    fun currentSession(): AppServerSession? = synchronized(lock) { session }

    private fun current(token: Long): Boolean = synchronized(lock) { !disposed && generation == token }

    /** Moves to `next` only while `token` still names the live start: a superseded start cannot show its state. */
    private fun set(token: Long, next: RagonState) {
        synchronized(lock) {
            if (disposed || generation != token) return
            state = next
        }
        observers.forEach { it.stateChanged(next) }
    }

    /** Starts the child once; nothing while one runs or a start is already queued. */
    fun ensureStarted() {
        val token = synchronized(lock) {
            if (disposed || session?.running == true || state is RagonState.Starting) return
            ++generation
        }
        executor { startNow(token) }
    }

    /** Stops the child and starts a fresh one (the window's Restart button). */
    fun restart() {
        val (token, old) = synchronized(lock) {
            if (disposed) return
            val old = session
            session = null
            ++generation to old
        }
        old?.stop()
        executor { startNow(token) }
    }

    fun dispose() {
        val old = synchronized(lock) {
            disposed = true
            generation++
            session.also { session = null }
        }
        old?.stop()
    }

    private fun startNow(token: Long) {
        if (!current(token)) return
        val found = find()
        if (found == null) {
            set(token, RagonState.MissingBinary(missing()))
            return
        }
        set(token, RagonState.Starting(found))
        val next = newSession(found, Bound(token, found))
        val stale = synchronized(lock) {
            if (disposed || generation != token) true else { session = next; false }
        }
        if (stale) { next.stop(); return }
        next.start()
        // A restart or the project's closing may have come while the child was spawning: it is not the live one.
        if (!current(token)) { next.stop(); return }
        if (!next.running) set(token, RagonState.Failed(found, Messages.text("ragonDidNotStart")))
    }

    /** The listener of one start: what a session of an older start says is ignored. */
    private inner class Bound(private val token: Long, private val found: Found) : SessionListener {
        override fun message(message: Map<String, Any?>, childGeneration: Int) {
            val source = synchronized(lock) { session?.takeIf { !disposed && generation == token } } ?: return
            onMessage(source, childGeneration, message)
        }
        override fun diagnostic(text: String) { if (current(token)) onLog(text) }
        override fun exited(code: Int?) {
            if (!current(token)) return
            onLog(
                if (code == null) Messages.text("appServerExited")
                else Messages.text("appServerExitedWithCode", "code" to code.toString()),
            )
            if (session?.running != true) set(token, RagonState.Failed(found, Messages.text("appServerWaitingForRestart")))
        }
        override fun initialized(answer: Map<String, Any?>) {
            if (!current(token)) return
            if (isRefusal(answer) || answer["error"] != null) {
                set(token, RagonState.Failed(found, Messages.text("initializeRefused")))
            } else {
                set(token, RagonState.Ready(found, (answer["result"] as? Map<*, *>)?.get("userAgent") as? String ?: "ragon app-server"))
            }
        }
        override fun initializeFailed(reason: String) {
            if (current(token)) set(token, RagonState.Failed(found, reason))
        }
    }

    /** Messages from the child for the panel. */
    @Volatile var onMessage: (AppServerSession, Int, Map<String, Any?>) -> Unit = { _, _, _ -> }
}
