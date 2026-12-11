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
