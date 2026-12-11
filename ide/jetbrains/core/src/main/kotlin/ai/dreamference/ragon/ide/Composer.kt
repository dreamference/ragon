package ai.dreamference.ragon.ide

/**
 * The composer's editor-context chip and the turn it submits (spec §4.1). Pure: the IDE collector is
 * passed in as a function, so a test can prove that a switched-off chip never reads editor data.
 */
class ComposerContext(@Volatile var enabled: Boolean = true) {
    /** The message with the context block in front of a turn's text; with the chip off the message is returned as it is and [collect] is never called. */
    fun apply(message: Any?, collect: () -> IdeContext?): Any? {
        if (!enabled) return message
        return ContextInjector.inject(message, collect())
    }

    private val submitting = java.util.concurrent.atomic.AtomicBoolean()
    private var conversation: AppServerSession? = null
    private var generation = -1
    private var threadId: String? = null

    /** First Send opens a thread and submits the turn to the same bridge generation. Called off the UI thread. */
    fun submit(session: AppServerSession, text: String, collect: () -> IdeContext?): Map<String, Any?>? {
        if (text.isBlank()) return null
        if (!submitting.compareAndSet(false, true)) return refusal("a message is already being submitted")
        try {
            val current = session.generation
            if (session !== conversation || generation != current) {
                conversation = session
                generation = current
                threadId = null
            }
            val content = ContextRenderer.apply(if (enabled) collect() else null, text)
            val thread = threadId ?: run {
                val reply = session.request("thread/start", emptyMap(), current).get()
                if (isRefusal(reply)) return reply
                val result = Json.asObject(reply["result"])
                val id = Json.asObject(result?.get("thread"))?.get("id") as? String
                if (id.isNullOrBlank()) return refusal("the bridge did not start a conversation")
                threadId = id
                id
            }
            val params = mapOf("threadId" to thread, "input" to listOf(mapOf("type" to "text", "text" to content, "text_elements" to emptyList<Any?>())))
            val reply = session.request("turn/start", params, current).get()
            return when {
                isRefusal(reply) -> reply
                reply["result"] == null || reply["error"] != null -> refusal("the bridge refused the turn")
                else -> null
            }
        } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
            return refusal("message submission was interrupted")
        } catch (e: java.util.concurrent.ExecutionException) {
            return refusal("the bridge did not answer the message")
        } finally {
            submitting.set(false)
        }
    }

    companion object {
        /** A `turn/start` with the user's text as its one input item. */
        fun turn(id: Any, threadId: String, text: String): Map<String, Any?> = linkedMapOf(
            "id" to id,
            "method" to "turn/start",
            "params" to linkedMapOf<String, Any?>(
                "threadId" to threadId,
                "input" to listOf(linkedMapOf<String, Any?>("type" to "text", "text" to text, "text_elements" to emptyList<Any?>())),
            ),
        )
    }
}

/** Which editors' problems go into the context: the selected one, then the other VISIBLE editors that hold a selection (a hidden tab's selection is not shown, so it is not read). */
object ContextSources {
    fun <E : Any> select(selected: E?, visible: List<E>, hasSelection: (E) -> Boolean): List<E> {
        val sources = ArrayList<E>()
        if (selected != null) sources.add(selected)
        for (other in visible) if (other !== selected && hasSelection(other)) sources.add(other)
        return sources
    }
}
