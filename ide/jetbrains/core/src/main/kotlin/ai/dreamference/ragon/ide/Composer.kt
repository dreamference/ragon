package ai.dreamference.ragon.ide

import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutionException
import java.util.concurrent.atomic.AtomicBoolean

/**
 * The composer's "Editor context" switch (spec §4.1). Pure: the IDE collector is passed in as a
 * function, so a test can prove that a switched-off chip never reads editor data.
 */
class ComposerContext(@Volatile var enabled: Boolean = true) {
    /** What the next message carries; null, without calling [read], when the switch is off. */
    fun capture(read: () -> IdeContext?): IdeContext? = if (enabled) read() else null
}

/** The turns the tool window sends to one initialized bridge child, in one conversation. */
class Conversation(
    private val session: AppServerSession,
    private val generation: Int,
    private val cwd: String? = null,
) {
    private val submitting = AtomicBoolean()
    /** The conversation's thread, once the first send started it. */
    @Volatile var threadId: String? = null
        private set

    @Volatile var runningTurnId: String? = null
        private set

    /** Tracks the running turn of this conversation from ordered bridge notifications. */
    fun acceptTurnEvent(message: Map<String, Any?>): Boolean {
        val method = message["method"]
        if (method != "turn/started" && method != "turn/completed") return false
        val params = Json.asObject(message["params"]) ?: return false
        if (threadId == null || params["threadId"] != threadId) return false
        val id = Json.asObject(params["turn"])?.get("id") as? String ?: return false
        if (method == "turn/completed" && id != runningTurnId) return false
        runningTurnId = if (method == "turn/started") id else null
        return true
    }

    /** Stops the turn the user selected, provided it is still running. Called off the UI thread. */
    fun interruptTurn(turnId: String): CompletableFuture<Map<String, Any?>>? {
        val thread = threadId ?: return null
        if (runningTurnId != turnId) return null
        return session.request("turn/interrupt", mapOf("threadId" to thread, "turnId" to turnId), generation)
    }

    /**
     * Sends [text] with [context] in front of it; the first send starts the thread. Returns null when
     * the turn was accepted, or the refusal. Waits for the bridge, so it is called off the UI thread.
     */
    fun submit(text: String, context: IdeContext?): Map<String, Any?>? {
        if (text.isBlank()) return null
        if (!submitting.compareAndSet(false, true)) return refusal(Messages.text("alreadySending"))
        try {
            val thread = threadId ?: run {
                val reply = session.request("thread/start", cwd?.let { mapOf("cwd" to it) }.orEmpty(), generation).get()
                if (isRefusal(reply)) return reply
                val id = Json.asObject(Json.asObject(reply["result"])?.get("thread"))?.get("id") as? String
                if (id.isNullOrBlank()) return refusal(Messages.text("threadNotStarted"))
                threadId = id
                id
            }
            val input = mapOf("type" to "text", "text" to ContextRenderer.apply(context, text), "text_elements" to emptyList<Any?>())
            val reply = session.request("turn/start", mapOf("threadId" to thread, "input" to listOf(input)), generation).get()
            return when {
                isRefusal(reply) -> reply
                reply["result"] == null || reply["error"] != null -> refusal(Messages.text("turnRefused"))
                else -> null
            }
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
            return refusal(Messages.text("sendInterrupted"))
        } catch (_: ExecutionException) {
            return refusal(Messages.text("noAnswer"))
        } finally {
            submitting.set(false)
        }
    }
}

object ContextSources {
    /** Which editors' problems go into the context: the selected one, then the other VISIBLE editors that hold a selection (a hidden tab's selection is not shown, so it is not read). */
    fun <E : Any> select(selected: E?, visible: List<E>, hasSelection: (E) -> Boolean): List<E> =
        listOfNotNull(selected) + visible.filter { it !== selected && hasSelection(it) }

    /** [path] as the agent can open it: relative to the project folder, which is the thread's cwd, or whole when it is outside. Both use `/`. */
    fun displayPath(path: String, projectDir: String?): String {
        val root = projectDir?.trimEnd('/') ?: return path
        return if (path.startsWith("$root/")) path.removePrefix("$root/") else path
    }
}
