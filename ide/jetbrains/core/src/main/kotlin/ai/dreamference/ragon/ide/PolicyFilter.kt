package ai.dreamference.ragon.ide

import java.io.File
import java.io.IOException

/** The key of a refusal, as the desktop app's main process answers its window. */
const val FAILED = "__ragonFailed"

/** The messages this module can put in front of the user. */
object FilterText {
    const val NO_ASK_THREADS = "the editor's panel starts no Ask thread: open Ask in the Ragon app"
    fun noPrompt(name: String) = "the prompt $name could not be composed"
}

fun refusal(message: String): Map<String, Any?> = linkedMapOf(FAILED to message)

fun isRefusal(answer: Any?): Boolean = Json.asObject(answer)?.get(FAILED) is String

/** The Ask folders' reading, the same as the desktop app's `ask.ts`, so both hosts tell an Ask thread the same way. */
object AskFolders {
    fun askRoot(codexHome: String): String = File(codexHome, "ask").path

    fun validThreadId(id: String): Boolean = id.isNotEmpty() && id.length <= 128 && id.all { it.isLetterOrDigit() && it.code < 128 || it == '_' || it == '-' }

    private fun realDir(path: String): File? = try {
        File(path).canonicalFile.takeIf { it.isDirectory }
    } catch (_: IOException) {
        null
    }

    fun folderOf(root: String, threadId: String): String? {
        if (!validThreadId(threadId)) return null
        val folder = realDir(File(root, threadId).path) ?: return null
        val realRoot = realDir(root) ?: return null
        return if (folder.parentFile == realRoot) folder.path else null
    }

    fun isWorkFolder(root: String, folder: String): Boolean {
        if (!File(folder).isAbsolute) return false
        val real = realDir(folder) ?: return false
        if (root.isEmpty()) return true
        val realRoot = realDir(root) ?: File(root).absoluteFile.normalize()
        return !(real == realRoot || real.toPath().startsWith(realRoot.toPath()))
    }
}

/** What the host knows when one panel message is vetted. */
class EditorPrompts(
    private val prompt: Pair<String, String>?,
    private val airgapped: Boolean,
    private val askRoot: String,
    private val sandbox: ((String) -> WorkspaceSandbox)? = null,
) : PromptSource {
    override fun composed(name: String): String {
        if (name in Policy.DEFAULT.scratchPrompts) throw Refused(FilterText.NO_ASK_THREADS)
        if (prompt != null && prompt.first == name) return prompt.second
        throw Refused(FilterText.noPrompt(name))
    }

    override fun newScratchFolder(): String = throw Refused(FilterText.NO_ASK_THREADS)
    override fun scratchFolderOf(threadId: String): String? = AskFolders.folderOf(askRoot, threadId)
    override fun airgappedOn(threadId: String?): Boolean = airgapped
    override fun repoCheckout(cwd: String): Boolean? = null
    override fun repoThreadCwd(threadId: String): String? = null
    override fun repoThreadFullAccess(threadId: String): Boolean = false
    override fun isBridge(): Boolean = false
    override fun workFolder(cwd: String): Boolean = AskFolders.isWorkFolder(askRoot, cwd)
    override fun workspaceSandbox(threadId: String): WorkspaceSandbox = sandbox?.invoke(threadId) ?: WorkspaceSandbox()
}

/** The prompt a host composes before vetting `message`, or null: none named, or an Ask or phone-repository one the panel never starts. */
fun promptToCompose(message: Any?, policy: Policy = Policy.DEFAULT): String? {
    val name = Vetting.namedPrompt(message, policy) ?: return null
    return if (name !in policy.scratchPrompts && name !in policy.repoPrompts) name else null
}

/** What the child wrote, after the filter. */
sealed interface FromServer {
    data class Deliver(val message: Map<String, Any?>) : FromServer
    data class ProtocolError(val line: String) : FromServer
}

/** What the panel sent, after the filter. */
sealed interface FromPanel {
    data class Send(val message: Map<String, Any?>) : FromPanel
    data class Refuse(val refusal: Map<String, Any?>) : FromPanel
}

/** What the filter made of an account message. */
sealed interface AccountAnswer {
    data class Accept(val message: Map<String, Any?>) : AccountAnswer
    data class Refuse(val refusal: Map<String, Any?>) : AccountAnswer
}

/**
 * The filter of one `ragon app-server` child: the server's requests still waiting on an answer and
 * the folder of each thread the server named. A new child starts with a new filter (`reset`).
 */
class PolicyFilter(private val policy: Policy = Policy.DEFAULT) {
    private val pending = LinkedHashSet<String>()
    private val places = HashMap<String, String>()

    @Synchronized fun reset() { pending.clear(); places.clear() }
    @Synchronized fun pendingRequests(): List<String> = pending.toList()
    @Synchronized fun placeOf(threadId: String): String? = places[threadId]

    /** One line the child wrote on stdout. A server request is remembered until it is answered or resolved. */
    @Synchronized
    fun fromServer(line: String): FromServer? {
        if (line.isBlank()) return null
        val value = try { Json.parse(line) } catch (_: JsonException) { return FromServer.ProtocolError(line) }
        val obj = Json.asObject(value) ?: return FromServer.ProtocolError(line)
        val method = obj["method"] as? String
        val hasId = obj.containsKey("id")
        if (method == null && !(hasId && (obj.containsKey("result") || obj.containsKey("error")))) return FromServer.ProtocolError(line)
        Vetting.threadPlace(obj)?.let { places[it.first] = it.second }
        if (method != null && hasId) pending.add(Json.stringify(obj["id"]))
        val params = Json.asObject(obj["params"])
        if (method == "serverRequest/resolved" && !hasId && params != null && params.containsKey("requestId")) {
            pending.remove(Json.stringify(params["requestId"]))
        }
        return FromServer.Deliver(obj)
    }

    /** One account message from the panel to the host, held to the fields `desktopAccount` names. */
    fun account(message: Any?): AccountAnswer =
        try {
            AccountAnswer.Accept(Vetting.vetDesktopAccount(message, policy))
        } catch (e: Refused) {
            AccountAnswer.Refuse(refusal(e.message ?: "refused"))
        }

    /** One protocol message from the panel, vetted by the policy against this child's pending requests. */
    @Synchronized
    fun fromPanel(message: Any?, prompts: PromptSource): FromPanel =
        try {
            FromPanel.Send(Vetting.vetOutgoing(message, pending, prompts, policy))
        } catch (e: Refused) {
            FromPanel.Refuse(refusal(e.message ?: "refused"))
        }
}
