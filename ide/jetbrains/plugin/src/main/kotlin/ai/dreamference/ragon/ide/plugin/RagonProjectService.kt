package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.AppServerSession
import ai.dreamference.ragon.ide.ClientInfo
import ai.dreamference.ragon.ide.EditorHost
import ai.dreamference.ragon.ide.EditorPrompts
import ai.dreamference.ragon.ide.AskFolders
import ai.dreamference.ragon.ide.Found
import ai.dreamference.ragon.ide.NotInstalled
import ai.dreamference.ragon.ide.RagonFinder
import ai.dreamference.ragon.ide.SessionListener
import ai.dreamference.ragon.ide.isRefusal
import ai.dreamference.ragon.ide.ragonHome
import com.intellij.ide.plugins.PluginManagerCore
import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.components.Service
import com.intellij.openapi.extensions.PluginId
import com.intellij.openapi.project.Project
import java.io.File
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
 * One `ragon app-server` child per project window, started on the first time the tool window opens
 * and stopped when the project closes (spec §3.1). The policy filter sits inside the session.
 */
@Service(Service.Level.PROJECT)
class RagonProjectService(private val project: Project) : Disposable, SessionListener {
    interface Observer {
        fun stateChanged(state: RagonState)
        fun logLine(line: String)
    }

    private val observers = CopyOnWriteArrayList<Observer>()
    @Volatile var state: RagonState = RagonState.Idle
        private set
    /** The composer chip's toggle: off sends plain text (spec §4.1). */
    @Volatile var contextEnabled: Boolean = true

    /** What the chip shows now; reads the editor, so not on the UI thread. */
    fun chip(): ai.dreamference.ragon.ide.ContextChip =
        ai.dreamference.ragon.ide.ContextChip.of(ContextCollector.collect(project), contextEnabled)

    @Volatile private var session: AppServerSession? = null
    private val lock = Any()
    @Volatile private var stopping = false

    fun addObserver(observer: Observer) { observers.add(observer) }
    fun removeObserver(observer: Observer) { observers.remove(observer) }

    private fun set(next: RagonState) {
        state = next
        observers.forEach { it.stateChanged(next) }
    }

    private fun log(line: String) = observers.forEach { it.logLine(line) }

    private fun version(): String = PluginManagerCore.getPlugin(PluginId.getId("ai.dreamference.ragon"))?.version ?: "0"

    private fun projectDir(): File? = project.basePath?.let(::File)

    /** Finds `ragon` and starts the child, once; later calls do nothing while it runs. */
    fun ensureStarted() {
        synchronized(lock) {
            if (session?.running == true || state is RagonState.Starting) return
        }
        ApplicationManager.getApplication().executeOnPooledThread { startNow() }
    }

    /** Stops the child and starts a fresh one (the window's Restart button). */
    fun restart() {
        stopping = true
        session?.stop()
        stopping = false
        session = null
        ApplicationManager.getApplication().executeOnPooledThread { startNow() }
    }

    private fun startNow() {
        val setting = RagonSettings.getInstance().executable
        val found = RagonFinder.find(setting)
        if (found == null) {
            set(RagonState.MissingBinary(RagonFinder.notInstalled(setting)))
            return
        }
        set(RagonState.Starting(found))
        val next = AppServerSession(found, ClientInfo(version = version()), this, {
            EditorPrompts(null, true, AskFolders.askRoot(ragonHome()))
        }, cwd = projectDir())
        synchronized(lock) { session = next }
        next.start()
        if (!next.running) {
            set(RagonState.Failed(found, "ragon did not start"))
            return
        }
        try {
            val answer = next.handshake()
            if (isRefusal(answer) || answer["error"] != null) {
                set(RagonState.Failed(found, "ragon app-server refused initialize"))
            } else {
                val server = (answer["result"] as? Map<*, *>)?.get("userAgent") as? String ?: "ragon app-server"
                set(RagonState.Ready(found, server))
            }
        } catch (e: Exception) {
            set(RagonState.Failed(found, "no answer to initialize: ${e.message}"))
        }
    }

    /** One protocol message from the panel, through the filter; the refusal comes back, or null. Blocking. */
    fun send(message: Any?, withContext: Boolean = contextEnabled): Map<String, Any?>? {
        val s = session ?: return mapOf("__ragonFailed" to "ragon app-server is not running")
        val found = (state as? RagonState.Ready)?.found ?: return mapOf("__ragonFailed" to "ragon app-server is not ready")
        // The editor's context goes in front of a turn's text before the policy sees the message (spec §4.1); the composer's toggle turns it off.
        val sent = if (withContext) ai.dreamference.ragon.ide.ContextInjector.inject(message, ContextCollector.collect(project)) else message
        return EditorHost(s, found.path, projectDir()).send(sent)
    }

    override fun message(message: Map<String, Any?>) = log(ai.dreamference.ragon.ide.Json.stringify(message))
    override fun diagnostic(text: String) = log(text)
    override fun exited(code: Int?) {
        log("ragon app-server exited" + (code?.let { " with code $it" } ?: ""))
        val found = (state as? RagonState.Ready)?.found ?: (state as? RagonState.Starting)?.found
        // Stopped by the window (restart or close) leaves the state to the caller; an exit of its own is shown.
        if (found != null && session?.running != true && !stopping) set(RagonState.Failed(found, "ragon app-server exited; waiting for it to restart"))
    }

    override fun reconnected(answer: Map<String, Any?>) {
        val found = (state as? RagonState.Failed)?.found ?: return
        if (isRefusal(answer) || answer["error"] != null) {
            set(RagonState.Failed(found, "ragon app-server refused initialize after a restart"))
        } else {
            set(RagonState.Ready(found, (answer["result"] as? Map<*, *>)?.get("userAgent") as? String ?: "ragon app-server"))
        }
    }

    override fun dispose() {
        stopping = true
        session?.stop()
        session = null
    }
}
