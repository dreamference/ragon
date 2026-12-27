package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Json
import ai.dreamference.ragon.ide.FAILED
import ai.dreamference.ragon.ide.AppServerSession
import ai.dreamference.ragon.ide.ApprovalText
import ai.dreamference.ragon.ide.Messages as M
import ai.dreamference.ragon.ide.refusal
import ai.dreamference.ragon.ide.AnswerResult
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalHost
import ai.dreamference.ragon.ide.ApprovalKind
import ai.dreamference.ragon.ide.PendingApproval
import ai.dreamference.ragon.ide.UndoResult
import ai.dreamference.ragon.ide.ClientInfo
import ai.dreamference.ragon.ide.ComposerContext
import ai.dreamference.ragon.ide.ContextChip
import ai.dreamference.ragon.ide.Conversation
import ai.dreamference.ragon.ide.IdeContext
import ai.dreamference.ragon.ide.ProjectController
import ai.dreamference.ragon.ide.RagonState
import ai.dreamference.ragon.ide.RagonFinder
import ai.dreamference.ragon.ide.Transcript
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
        /** More text at the end of the conversation; must not wait for the UI thread. */
        fun logText(text: String)
        fun approvalsChanged(event: ApprovalEvent) {}
        fun turnChanged() {}
    }

    private val observers = CopyOnWriteArrayList<Observer>()

    private fun version(): String = PluginManagerCore.getPlugin(PluginId.getId("ai.dreamference.ragon"))?.version ?: "0"

    private fun projectDir(): File? = project.basePath?.let(::File)

    private val transcript = Transcript { active?.conversation?.threadId }

    /** Hands the text on in the order the transcript made it, whichever thread it came from. */
    private fun show(text: Transcript.() -> String?) = synchronized(transcript) {
        transcript.text()?.let { added -> observers.forEach { it.logText(added) } }
    }

    /** A line of the window's own in the conversation. */
    fun log(line: String) = show { line(line) }

    /** What the user is sending. */
    fun logUser(text: String) = show { user(text) }

    private class Ix4c(
        val session: AppServerSession,
        val generation: Int,
        val approvals: ApprovalCoordinator,
        val conversation: Conversation,
    )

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
            currentIx4c()?.takeIf { it.session === source && it.generation == generation }?.let {
                if (it.conversation.acceptTurnEvent(message)) observers.forEach { observer -> observer.turnChanged() }
                it.approvals.handleServerMessage(message)
            }
            show { message(message) }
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

    private fun requestFailure(answer: Map<String, Any?>?, failure: Throwable?): String? {
        if (failure != null) return M.text("noAnswer")
        (answer?.get(FAILED) as? String)?.let { return it }
        val error = answer?.get("error") ?: return null
        return Json.asObject(error)?.get("message") as? String ?: M.text("turnRefused")
    }

    private fun createIx4c(session: AppServerSession, generation: Int): Ix4c {
        val conversation = Conversation(session, generation, projectDir()?.path)
        val coordinator = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean =
                    session.send(mapOf("id" to id, "result" to mapOf("decision" to decision), "seen" to seen), generation) == null

                override fun requestServer(method: String, params: Map<String, Any?>) {
                    // Nothing else hears this answer: say in the panel why the request did not go through.
                    session.request(method, params, generation).whenComplete { answer, failure ->
                        requestFailure(answer, failure)?.let(::log)
                    }
                }

                override fun notify(event: ApprovalEvent) = observers.forEach { it.approvalsChanged(event) }
            },
            IdeBuffers,
            { listOfNotNull(projectDir()?.path) },
            // Undo, review and the diff rows act on the thread the window shows; a sub-agent may speak last.
            activeThread = { conversation.threadId },
        )
        return Ix4c(session, generation, coordinator, conversation)
    }

    fun answerApproval(coordinator: ApprovalCoordinator, approval: PendingApproval, decision: String): String? {
        if (coordinator !== approvals) return M.text("staleSession")
        val result = when (approval.kind) {
            ApprovalKind.FILE_CHANGE -> coordinator.answerFileChange(approval, decision)
            ApprovalKind.COMMAND -> coordinator.answerCommand(approval, decision)
        }
        return when (result) {
            is AnswerResult.Won -> null
            is AnswerResult.Lost -> ApprovalText.refusal(result)
        }
    }

    fun openDiff(coordinator: ApprovalCoordinator, threadId: String, turnId: String, itemId: String): Boolean {
        if (coordinator !== approvals) return false
        return DiffOpener.open(project, coordinator, threadId, turnId, itemId, isCurrent = { coordinator === approvals }) { decision, preview ->
            if (coordinator === approvals) {
                val result = coordinator.answerFromDiff(preview, decision)
                if (result is AnswerResult.Lost) log(ApprovalText.refusal(result))
            }
        }
    }

    fun undoLastTurn(): UndoResult? = approvals?.undoTurn(IdeUndoApplier(project))

    /** The composer's editor-context switch, on by default (spec §4.1). */
    val composer = ComposerContext()

    /** The editor context the next message carries, or null when the switch or the feature is off. Called on the UI thread. */
    fun editorContext(): IdeContext? =
        if (approvals == null) null else composer.capture { ContextCollector.collect(project) }

    /** The cheap part of the line above the message box, without the selected text. Called on the UI thread. */
    fun chipLook(): ContextCollector.Look? =
        if (approvals == null || !composer.enabled) null else runCatching { ContextCollector.look(project, withText = false) }.getOrNull()

    /** What that line says of it: reads the problems, so it is called off the UI thread. */
    fun chipLine(look: ContextCollector.Look?): String =
        ContextChip.describe(look?.takeUnless { project.isDisposed }?.let { ContextCollector.finish(project, it) })

    /** Sends one message to this initialized bridge child, starting its thread on the first send. Called off the UI thread. */
    fun submit(text: String, context: IdeContext?): Map<String, Any?>? {
        val ix4c = currentIx4c() ?: return refusal(M.text("notReady"))
        return ix4c.conversation.submit(text, context)
    }

    val runningTurnId: String? get() = currentIx4c()?.conversation?.runningTurnId

    fun interruptTurn(turnId: String) {
        currentIx4c()?.conversation?.interruptTurn(turnId)?.whenComplete { reply, error ->
            val detail = (reply?.get(FAILED) as? String) ?: Json.asObject(reply?.get("error"))?.get("message") as? String
            if (detail != null) log(detail) else if (error != null) log(M.text("noAnswer"))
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
        val s = controller.currentSession() ?: return refusal(M.text("notRunning"))
        if (controller.state !is RagonState.Ready) return refusal(M.text("notReady"))
        return s.send(message)
    }

    override fun dispose() = controller.dispose()
}
