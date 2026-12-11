package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.AppServerSession
import ai.dreamference.ragon.ide.ClientInfo
import ai.dreamference.ragon.ide.ProjectController
import ai.dreamference.ragon.ide.RagonState
import ai.dreamference.ragon.ide.RagonFinder
import com.intellij.ide.plugins.PluginManagerCore
import com.intellij.openapi.Disposable
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.components.Service
import com.intellij.openapi.extensions.PluginId
import com.intellij.openapi.project.Project
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList

/**
 * One `ragon app-server` child per project window, started on the first time the tool window opens
 * and stopped when the project closes (spec §3.1). The start logic (one child at most, none after
 * the project closes) is `ProjectController`, which runs without the IDE; this holds what needs it.
 */
@Service(Service.Level.PROJECT)
class RagonProjectService(private val project: Project) : Disposable {
    interface Observer {
        fun stateChanged(state: RagonState)
        fun logLine(line: String)
    }

    private val observers = CopyOnWriteArrayList<Observer>()

    private fun version(): String = PluginManagerCore.getPlugin(PluginId.getId("ai.dreamference.ragon"))?.version ?: "0"

    private fun projectDir(): File? = project.basePath?.let(::File)

    private fun log(line: String) = observers.forEach { it.logLine(line) }

    private val controller = ProjectController(
        find = { RagonFinder.find(RagonSettings.getInstance().executable) },
        missing = { RagonFinder.notInstalled(RagonSettings.getInstance().executable) },
        newSession = { found, listener ->
            AppServerSession(found, ClientInfo(version = version()), listener, cwd = projectDir())
        },
        executor = { task -> ApplicationManager.getApplication().executeOnPooledThread(task) },
        onLog = ::log,
    ).also { c ->
        c.onMessage = { message -> log(ai.dreamference.ragon.ide.Json.stringify(message)) }
        c.addObserver(object : ProjectController.Observer {
            override fun stateChanged(state: RagonState) = observers.forEach { it.stateChanged(state) }
        })
    }

    val state: RagonState get() = controller.state

    fun addObserver(observer: Observer) { observers.add(observer) }
    fun removeObserver(observer: Observer) { observers.remove(observer) }

    /** Finds `ragon` and starts the child, once; later calls do nothing while it runs. */
    fun ensureStarted() = controller.ensureStarted()

    /** Stops the child and starts a fresh one (the window's Restart button). */
    fun restart() = controller.restart()

    /**
     * One protocol message from the panel, to `ragon ide-bridge`, which vets it with the shared policy.
     * Null when it was written; a message the policy refuses comes back as a line to the panel, not here.
     */
    fun send(message: Any?): Map<String, Any?>? {
        val s = controller.currentSession() ?: return mapOf("__ragonFailed" to "ragon app-server is not running")
        if (controller.state !is RagonState.Ready) return mapOf("__ragonFailed" to "ragon app-server is not ready")
        return s.send(message)
    }

    val composer = ai.dreamference.ragon.ide.ComposerContext()

    fun chip() = ai.dreamference.ragon.ide.ContextChip.capture(composer.enabled) { ContextCollector.collect(project) }

    fun submit(text: String): Map<String, Any?>? {
        val s = controller.currentSession()
        if (s == null || controller.state !is RagonState.Ready) return mapOf("__ragonFailed" to "ragon app-server is not ready")
        return composer.submit(s, text) { ContextCollector.collect(project) }
    }

    override fun dispose() = controller.dispose()
}
