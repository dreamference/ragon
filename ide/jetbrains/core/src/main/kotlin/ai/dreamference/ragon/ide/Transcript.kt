package ai.dreamference.ragon.ide

/**
 * The conversation as plain text for the tool window: what was said, which commands Ragon runs or asks
 * to run, which files changed, and what went wrong. Every other protocol message is the editor's business and shows nothing.
 * Each function returns the text to append; called from the reader and UI threads.
 */
class Transcript(private val thread: () -> String?) {
    /** The answer whose streamed text ends the transcript, its line still open. */
    private var open: String? = null
    private val streamed = HashSet<String>()
    /** The notices shown: one about the settings comes at the start and again with each thread. */
    private val noticed = HashSet<String>()

    /** A line of the window's own, on a line of its own. */
    @Synchronized fun line(text: String): String {
        val gap = if (open == null) "" else "\n"
        open = null
        return "$gap$text\n"
    }

    /** What the user sent, marked as theirs. */
    fun user(text: String): String = line(text.trim().lines().joinToString("\n") { "> $it" })

    /** The text for one message from the app-server or the bridge, or null when it is not for the user. */
    @Synchronized fun message(message: Map<String, Any?>): String? {
        if (message["method"] == null) return (message[FAILED] as? String)?.let(::line)
        val params = Json.asObject(message["params"]) ?: return null
        // A sub-agent's thread runs over the same connection; only the window's own conversation is shown.
        if (params["threadId"].let { it != null && it != thread() }) return null
        return when (message["method"]) {
            "item/agentMessage/delta" -> delta(params["itemId"] as? String, params["delta"] as? String)
            "item/started" -> Json.asObject(params["item"])?.takeIf { it["type"] == "commandExecution" }
                ?.let { it["command"] as? String }?.let { line("$ $it") }
            "item/completed" -> Json.asObject(params["item"])?.let(::completed)
            "error" -> (Json.asObject(params["error"])?.get("message") as? String)?.let(::line)
            "warning" -> notice(params["message"] as? String)
            "configWarning" -> (params["summary"] as? String)?.let { notice(listOfNotNull(it, params["details"] as? String).joinToString("\n")) }
            else -> null
        }
    }

    private fun notice(text: String?): String? = text?.takeIf(noticed::add)?.let(::line)

    private fun delta(id: String?, text: String?): String? {
        if (id == null || text.isNullOrEmpty()) return null
        val gap = if (open == null || open == id) "" else "\n"
        open = id
        streamed.add(id)
        return gap + text
    }

    private fun completed(item: Map<String, Any?>): String? = when (item["type"]) {
        "agentMessage" -> {
            val id = item["id"]
            when {
                !streamed.remove(id) -> (item["text"] as? String)?.takeIf { it.isNotBlank() }?.let(::line)
                open == id -> { open = null; "\n" }
                else -> null
            }
        }
        "fileChange" -> (item["changes"] as? List<*>)?.takeIf { item["status"] == "completed" }
            ?.mapNotNull { Json.asObject(it)?.get("path") as? String }?.takeIf { it.isNotEmpty() }
            ?.let { line(Messages.text("ragonChanged", "files" to it.joinToString())) }
        else -> null
    }
}
