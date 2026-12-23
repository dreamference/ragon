package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.AppServerSession
import ai.dreamference.ragon.ide.Json
import ai.dreamference.ragon.ide.isRefusal
import ai.dreamference.ragon.ide.refusal
import ai.dreamference.ragon.ide.AnswerResult
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalHost
import ai.dreamference.ragon.ide.ApprovalIdentity
import ai.dreamference.ragon.ide.ApprovalKind
import ai.dreamference.ragon.ide.PendingApproval
import ai.dreamference.ragon.ide.UndoResult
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
import java.util.concurrent.ExecutionException
import java.util.concurrent.atomic.AtomicBoolean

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
        fun approvalsChanged(event: ApprovalEvent) {}
    }

    private val observers = CopyOnWriteArrayList<Observer>()

    private fun version(): String = PluginManagerCore.getPlugin(PluginId.getId("ai.dreamference.ragon"))?.version ?: "0"

    private fun projectDir(): File? = project.basePath?.let(::File)

    private fun log(line: String) = observers.forEach { it.logLine(line) }

    private class Ix4c(
        val session: AppServerSession,
        val generation: Int,
        val approvals: ApprovalCoordinator,
    ) {
        val submitting = AtomicBoolean()
        var threadId: String? = null
    }

    @Volatile private var active: Ix4c? = null

    private val controller: ProjectController = ProjectController(
        find = { RagonFinder.find(RagonSettings.getInstance().executable) },
        missing = { RagonFinder.notInstalled(RagonSettings.getInstance().executable) },
        newSession = { found, listener ->
            AppServerSession(found, ClientInfo(version = version()), listener, cwd = projectDir())
        },
        executor = { task -> ApplicationManager.getApplication().executeOnPooledThread(task) },
        onLog = ::log,
    ).also { c ->
        c.onMessage = { source, generation, message ->
            currentIx4c()?.takeIf { it.session === source && it.generation == generation }
                ?.approvals?.handleServerMessage(message)
            log(Json.stringify(message))
        }
        c.addObserver(object : ProjectController.Observer {
            override fun stateChanged(state: RagonState) {
                if (c.state !== state) return
                val session = c.currentSession()
                val generation = session?.approvalGeneration
                active = if (state is RagonState.Ready && session != null && generation != null) {
                    createIx4c(session, generation)
                } else null
                observers.forEach { it.stateChanged(state) }
            }
        })
    }

    private fun currentIx4c(): Ix4c? = active?.takeIf {
        controller.state is RagonState.Ready &&
            controller.currentSession() === it.session && it.session.approvalGeneration == it.generation
    }

    val approvals: ApprovalCoordinator? get() = currentIx4c()?.approvals

    private fun createIx4c(session: AppServerSession, generation: Int): Ix4c {
        val coordinator = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any): Boolean =
                    session.send(mapOf("id" to id, "result" to mapOf("decision" to decision)), generation) == null

                override fun requestServer(method: String, params: Map<String, Any?>) {
                    session.request(method, params, generation)
                }

                override fun notify(event: ApprovalEvent) = observers.forEach { it.approvalsChanged(event) }
            },
            IdeBuffers,
            { listOfNotNull(projectDir()?.path) },
        )
        return Ix4c(session, generation, coordinator)
    }

    fun answerApproval(coordinator: ApprovalCoordinator, approval: PendingApproval, decision: String): String? {
        if (coordinator !== approvals) return "The approval belongs to a previous session"
        val result = when (approval.kind) {
            ApprovalKind.FILE_CHANGE -> coordinator.answerFileChange(approval, decision)
            ApprovalKind.COMMAND -> coordinator.answerCommand(
                ApprovalIdentity(approval.requestId, approval.threadId, approval.turnId, approval.itemId), decision,
            )
        }
        return when (result) {
            is AnswerResult.Won -> null
            is AnswerResult.Lost -> result.message ?: result.reason
        }
    }

    fun openDiff(coordinator: ApprovalCoordinator, threadId: String, itemId: String): Boolean {
        if (coordinator !== approvals) return false
        return DiffOpener.open(project, coordinator, threadId, itemId, isCurrent = { coordinator === approvals }) { decision, preview ->
            if (coordinator === approvals) {
                val result = coordinator.answerFromDiff(preview, decision)
                if (result is AnswerResult.Lost) log(result.message ?: result.reason)
            }
        }
    }

    fun undoLastTurn(): UndoResult? = approvals?.undoTurn(IdeUndoApplier(project))

    /** Starts a thread on the first send and reuses it only for this initialized bridge child. */
    fun submit(text: String): Map<String, Any?>? {
        if (text.isBlank()) return null
        val ix4c = currentIx4c() ?: return refusal("the Ragon session is not ready for a turn")
        if (!ix4c.submitting.compareAndSet(false, true)) return refusal("a message is already being submitted")
        try {
            val thread = ix4c.threadId ?: run {
                val params = projectDir()?.let { mapOf("cwd" to it.path) }.orEmpty()
                val reply = ix4c.session.request("thread/start", params, ix4c.generation).get()
                if (isRefusal(reply)) return reply
                val result = Json.asObject(reply["result"])
                val id = Json.asObject(result?.get("thread"))?.get("id") as? String
                if (id.isNullOrBlank()) return refusal("the bridge did not start a conversation")
                ix4c.threadId = id
                id
            }
            val input = mapOf("type" to "text", "text" to text, "text_elements" to emptyList<Any?>())
            val reply = ix4c.session.request(
                "turn/start", mapOf("threadId" to thread, "input" to listOf(input)), ix4c.generation,
            ).get()
            return when {
                isRefusal(reply) -> reply
                reply["result"] == null || reply["error"] != null -> refusal("the bridge refused the turn")
                else -> null
            }
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            return refusal("message submission was interrupted")
        } catch (_: ExecutionException) {
            return refusal("the bridge did not answer the message")
        } finally {
            ix4c.submitting.set(false)
        }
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

    override fun dispose() = controller.dispose()
}
