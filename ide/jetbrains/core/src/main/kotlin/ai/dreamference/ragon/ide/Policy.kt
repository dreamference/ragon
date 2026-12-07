package ai.dreamference.ragon.ide

/**
 * What the Ragon UI may say to `ragon app-server` (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.4):
 * a Kotlin port of `desktop/shared/policy.ts` (itself a port of `ragon-rs/web/policy.rs`), reading the
 * same `policy.json` (copied from `ragon-rs/web/policy.json` at build time, never edited here) and
 * held to the same conformance cases (`ragon-rs/web/vectors/outgoing.json`). No IDE API here.
 */
class PolicyException(message: String) : Exception(message)

/** The rules of `policy.json` that the editor's filter uses (the admin and phone-only parts are not read). */
class Policy(
    val allowedRequests: Set<String>,
    val bridgeAllowedRequests: Set<String>,
    val allowedNotifications: Set<String>,
    val threadOpeners: Set<String>,
    val droppedThreadFields: List<String>,
    val promptField: String,
    val promptOpeners: Set<String>,
    val namedPrompts: Set<String>,
    val scratchPrompts: Set<String>,
    val repoPrompts: Set<String>,
    val repoThreadParams: Map<String, Any?>,
    val repoReadOnlyThreadParams: Map<String, Any?>,
    val pinnedTurnFields: List<String>,
    val scratchFields: List<String>,
    val scratchSandbox: String,
    val forkRequest: String,
    val importRequest: String,
    val refusedImportItems: Set<String>,
    val airgappedRefusedRequests: Set<String>,
    val airgappedRefusalReasons: Map<String, String>,
    val airgappedRefusedImportItems: Set<String>,
    val airgappedThreadConfig: Map<String, Any?>,
    val promptThreadConfig: Map<String, Map<String, Any?>>,
    val windowToolsField: String,
    val windowTools: Map<String, Any?>,
    /** The window's account messages: type to (field to kind), a kind being "text", "secret" or the list of values allowed. */
    val desktopAccount: Map<String, Map<String, Any>>,
) {
    companion object {
        private const val RESOURCE = "/ragon-policy.json"

        /** The policy compiled into the plugin: a running IDE cannot be pointed at a weaker file. */
        val DEFAULT: Policy by lazy {
            val stream = Policy::class.java.getResourceAsStream(RESOURCE) ?: throw PolicyException("policy.json is not packaged")
            parse(stream.bufferedReader(Charsets.UTF_8).use { it.readText() })
        }

        fun parse(text: String): Policy = parse(Json.parse(text))

        private fun accountMessages(value: Any?): Map<String, Map<String, Any>> {
            val messages = Json.asObject(Json.asObject(value)?.get("messages")) ?: throw PolicyException("policy.json: `desktopAccount.messages` must be an object")
            return messages.mapValues { (type, spec) ->
                val fields = Json.asObject(spec) ?: throw PolicyException("policy.json: the account message `$type` must be an object")
                fields.mapValues { (name, kind) ->
                    when {
                        kind == "text" || kind == "secret" -> kind as Any
                        kind is List<*> && kind.all { it is String } -> kind.map { it as String }.toSet()
                        else -> throw PolicyException("policy.json: the field `$name` of `$type` must be text, secret or a list of values")
                    }
                }
            }
        }

        fun parse(value: Any?): Policy {
            val root = Json.asObject(value) ?: throw PolicyException("policy.json: not an object")
            fun strings(key: String): List<String> {
                val list = root[key] as? List<*> ?: throw PolicyException("policy.json: `$key` must be a list of strings")
                return list.map { it as? String ?: throw PolicyException("policy.json: `$key` must be a list of strings") }
            }
            fun string(key: String): String = root[key] as? String ?: throw PolicyException("policy.json: `$key` must be a string")
            fun obj(key: String): Map<String, Any?> = Json.asObject(root[key]) ?: throw PolicyException("policy.json: `$key` must be an object")
            val reasons = Json.asObject(root["airgappedRefusalReasons"] ?: LinkedHashMap<String, Any?>())
                ?.mapValues { it.value as? String ?: throw PolicyException("policy.json: a refusal reason must be a string") }
                ?: throw PolicyException("policy.json: `airgappedRefusalReasons` must be an object")
            val promptConfig = (Json.asObject(root["promptThreadConfig"] ?: LinkedHashMap<String, Any?>())
                ?: throw PolicyException("policy.json: `promptThreadConfig` must be an object"))
                .mapValues { Json.asObject(it.value) ?: throw PolicyException("policy.json: the config of the prompt `${it.key}` must be an object") }
            val policy = Policy(
                allowedRequests = strings("allowedRequests").toSet(),
                bridgeAllowedRequests = strings("bridgeAllowedRequests").toSet(),
                allowedNotifications = strings("allowedNotifications").toSet(),
                threadOpeners = strings("threadOpeners").toSet(),
                droppedThreadFields = strings("droppedThreadFields"),
                promptField = string("promptField"),
                promptOpeners = strings("promptOpeners").toSet(),
                namedPrompts = strings("namedPrompts").toSet(),
                scratchPrompts = strings("scratchPrompts").toSet(),
                repoPrompts = strings("repoPrompts").toSet(),
                repoThreadParams = obj("repoThreadParams"),
                repoReadOnlyThreadParams = obj("repoReadOnlyThreadParams"),
                pinnedTurnFields = strings("pinnedTurnFields"),
                scratchFields = strings("scratchFields"),
                scratchSandbox = string("scratchSandbox"),
                forkRequest = string("forkRequest"),
                importRequest = string("importRequest"),
                refusedImportItems = strings("refusedImportItems").toSet(),
                airgappedRefusedRequests = strings("airgappedRefusedRequests").toSet(),
                airgappedRefusalReasons = reasons,
                airgappedRefusedImportItems = strings("airgappedRefusedImportItems").toSet(),
                airgappedThreadConfig = obj("airgappedThreadConfig"),
                promptThreadConfig = promptConfig,
                windowToolsField = string("windowToolsField"),
                windowTools = obj("windowTools"),
                desktopAccount = accountMessages(root["desktopAccount"]),
            )
            for ((name, spec) in policy.windowTools) {
                if (Json.asObject(spec)?.get("name") != name) throw PolicyException("policy.json: the window tool `$name` must carry its own name")
            }
            fun check(ok: Boolean, message: String) { if (!ok) throw PolicyException("policy.json: $message") }
            check(policy.scratchPrompts.all { it in policy.namedPrompts }, "every scratch prompt must also be a named prompt")
            check(policy.repoPrompts.all { it in policy.namedPrompts }, "every repo prompt must also be a named prompt")
            check(policy.repoPrompts.none { it in policy.scratchPrompts }, "a repo prompt cannot also be a scratch prompt")
            check(policy.bridgeAllowedRequests.all { it in policy.allowedRequests }, "every request a phone bridge may send must be allowed")
            check(policy.airgappedRefusedRequests.all { it in policy.allowedRequests }, "every request refused at airgapped on must be allowed at off")
            for (method in policy.airgappedRefusalReasons.keys) {
                check(method in policy.airgappedRefusedRequests, "`$method` has a reason to be refused at on but is not refused there")
            }
            check(policy.promptOpeners.all { it in policy.threadOpeners }, "every prompt opener must also be a thread opener")
            return policy
        }
    }
}

/** What a `workspaceWrite` sandbox policy holds beside its type. */
data class WorkspaceSandbox(
    val networkAccess: Boolean = false,
    val writableRoots: List<String> = emptyList(),
    val excludeTmpdirEnvVar: Boolean = false,
    val excludeSlashTmp: Boolean = false,
)

/** Where the policy gets what the page may only name: a prompt's composed text, folders and the air-gap level. */
interface PromptSource {
    fun composed(name: String): String
    fun newScratchFolder(): String
    fun scratchFolderOf(threadId: String): String?
    fun airgappedOn(threadId: String?): Boolean
    fun repoCheckout(cwd: String): Boolean?
    fun repoThreadCwd(threadId: String): String?
    fun repoThreadFullAccess(threadId: String): Boolean
    fun isBridge(): Boolean
    fun workFolder(cwd: String): Boolean = false
    fun workspaceSandbox(threadId: String): WorkspaceSandbox = WorkspaceSandbox()
}

/** A refused frame: the reason is what the panel shows. */
class Refused(message: String) : Exception(message)

object Vetting {
    private fun obj(v: Any?): Map<String, Any?>? = Json.asObject(v)

    const val ACCOUNT_TEXT_MAX = 256
    const val ACCOUNT_SECRET_MAX = 1024
    private val CONTROL = Regex("[\\u0000-\\u001f\\u007f-\\u009f]")

    /**
     * Checks an account message from the panel (`desktopAccount`): a type the policy names, exactly its
     * fields, each of its kind. A refusal names the message and the field, never what the field held.
     * JavaScript counts a string in UTF-16 units, as Kotlin does, so the lengths agree.
     */
    fun vetDesktopAccount(message: Any?, policy: Policy = Policy.DEFAULT): Map<String, Any?> {
        val m = obj(message)
        val type = m?.get("type") as? String ?: throw Refused("an account message must name its type")
        val fields = policy.desktopAccount[type] ?: throw Refused("not an account message the policy names")
        for (key in m.keys) if (key != "type" && key !in fields) throw Refused("`$type` carries a field the policy does not name")
        for ((key, kind) in fields) {
            val item = m[key]
            val ok = when (kind) {
                "text" -> item is String && item.isNotEmpty() && item.length <= ACCOUNT_TEXT_MAX && !CONTROL.containsMatchIn(item)
                "secret" -> item is String && item.length <= ACCOUNT_SECRET_MAX
                else -> item is String && item in (kind as Set<*>)
            }
            if (!ok) {
                val what = when (kind) {
                    "text" -> "text of 1 to $ACCOUNT_TEXT_MAX characters"
                    "secret" -> "a secret of at most $ACCOUNT_SECRET_MAX characters"
                    else -> "one of its values"
                }
                throw Refused("`$type`: `$key` is missing or not $what")
            }
        }
        return m
    }

    @Suppress("UNCHECKED_CAST")
    private fun mutable(v: Any?): JsonObject = LinkedHashMap(v as Map<String, Any?>)

    fun namedPrompt(message: Any?, policy: Policy = Policy.DEFAULT): String? {
        val m = obj(message) ?: return null
        val method = m["method"] as? String ?: return null
        if (method !in policy.promptOpeners) return null
        val name = obj(m["params"])?.get(policy.promptField)
        return if (name is String && name != "default" && name in policy.namedPrompts) name else null
    }

    private fun threadIdOf(message: Map<String, Any?>): String? = obj(message["params"])?.get("threadId") as? String

    fun airgapThread(message: Any?, policy: Policy = Policy.DEFAULT): String? {
        val m = obj(message) ?: return null
        val method = m["method"] as? String ?: return null
        if (!m.containsKey("id") || method !in policy.airgappedRefusedRequests) return null
        return threadIdOf(m)
    }

    /** The thread a server message describes and its folder, if it carries one. */
    fun threadPlace(value: Any?): Pair<String, String>? {
        val m = obj(value) ?: return null
        val holder = obj(obj(m["params"])?.get("thread")) ?: obj(obj(m["result"])?.get("thread")) ?: return null
        val id = holder["id"] as? String ?: return null
        val cwd = holder["cwd"] as? String ?: return null
        return id to cwd
    }

    fun levelMatters(message: Any?, policy: Policy = Policy.DEFAULT): Boolean {
        val m = obj(message) ?: return false
        val method = m["method"] as? String ?: return false
        if (!m.containsKey("id")) return false
        return method in policy.airgappedRefusedRequests || method in policy.threadOpeners || method == policy.importRequest
    }

    private fun promptOfFolder(policy: Policy, folder: String): String? {
        val base = folder.substringAfterLast('/')
        return policy.promptThreadConfig.keys.firstOrNull { base.startsWith("$it-") }
    }

    private fun confine(policy: Policy, params: JsonObject, folder: String) {
        policy.scratchFields.forEach { params.remove(it) }
        params["cwd"] = folder
        params["sandbox"] = policy.scratchSandbox
    }

    private fun turnSandboxPolicy(w: WorkspaceSandbox, readOnly: Boolean): Map<String, Any?> =
        if (readOnly) linkedMapOf("type" to "readOnly", "networkAccess" to w.networkAccess)
        else linkedMapOf(
            "type" to "workspaceWrite",
            "writableRoots" to w.writableRoots.toList(),
            "networkAccess" to w.networkAccess,
            "excludeTmpdirEnvVar" to w.excludeTmpdirEnvVar,
            "excludeSlashTmp" to w.excludeSlashTmp,
        )

    private fun vetThreadParams(policy: Policy, method: String, original: Map<String, Any?>, prompts: PromptSource): JsonObject {
        val params = mutable(original)
        policy.droppedThreadFields.forEach { params.remove(it) }
        var existing = (params["threadId"] as? String)?.let { prompts.scratchFolderOf(it) }
        val cwdParam = params["cwd"] as? String
        val moved = if (existing != null && method == policy.forkRequest && cwdParam != null && prompts.workFolder(cwdParam)) cwdParam else null
        if (moved != null) existing = null
        if (moved != null || existing != null) confine(policy, params, moved ?: existing!!)
        val existingRepoCwd = (params["threadId"] as? String)?.let { prompts.repoThreadCwd(it) }
        if (existingRepoCwd != null) {
            policy.scratchFields.forEach { params.remove(it) }
            params["cwd"] = existingRepoCwd
            val readOnly = prompts.repoCheckout(existingRepoCwd) == true
            params.putAll(if (readOnly) policy.repoReadOnlyThreadParams else policy.repoThreadParams)
        }
        if (params.containsKey(policy.windowToolsField)) {
            val names = params.remove(policy.windowToolsField)
            if (names !is List<*> || !names.all { it is String }) throw Refused("`${policy.windowToolsField}` must list tool names")
            val tools = names.map { name ->
                policy.windowTools[name as String] ?: throw Refused("no window tool named \"$name\"")
            }
            if (tools.isNotEmpty()) params["dynamicTools"] = tools
        }
        var config: JsonObject = if (prompts.airgappedOn(null)) LinkedHashMap(policy.airgappedThreadConfig) else LinkedHashMap()
        val resumedAs = existing?.let { promptOfFolder(policy, it) }
        if (resumedAs != null) config.putAll(policy.promptThreadConfig[resumedAs]!!)
        if (existingRepoCwd != null) {
            for (prompt in policy.repoPrompts) policy.promptThreadConfig[prompt]?.let { config.putAll(it) }
        }
        val named = params.containsKey(policy.promptField)
        val name = params.remove(policy.promptField)
        if (named && name !is String) throw Refused("`${policy.promptField}` must name a prompt")
        if (name is String && name !in policy.namedPrompts) {
            throw Refused("no prompt named \"$name\" may be chosen here; named prompts: ${policy.namedPrompts.sorted().joinToString(", ")}")
        }
        if (method in policy.promptOpeners && prompts.isBridge() &&
            !(name is String && (name in policy.scratchPrompts || name in policy.repoPrompts))
        ) throw Refused("a phone bridge starts only Ask threads or chat-work threads in a forge checkout")
        if (method !in policy.promptOpeners && prompts.isBridge() && existing == null && existingRepoCwd == null) {
            throw Refused("a phone bridge resumes only Ask threads or chat-work threads")
        }
        if (name is String) policy.promptThreadConfig[name]?.let { config.putAll(it) }
        if (config.isNotEmpty()) params["config"] = config
        if (name !is String) return params
        if (name in policy.repoPrompts) {
            val cwd = params["cwd"] as? String
            val readOnly = if (cwd != null) prompts.repoCheckout(cwd) else null
            if (readOnly == null) throw Refused("a chat-work thread starts only in a checkout ragon web made for it")
            policy.scratchFields.filter { it != "cwd" }.forEach { params.remove(it) }
            params.putAll(if (readOnly) policy.repoReadOnlyThreadParams else policy.repoThreadParams)
        }
        if (name != "default") params["baseInstructions"] = prompts.composed(name)
        if (name in policy.scratchPrompts) confine(policy, params, prompts.newScratchFolder())
        return params
    }

    private fun vetImportParams(policy: Policy, original: Map<String, Any?>, airgappedOn: Boolean): JsonObject {
        val items = original["migrationItems"] as? List<*> ?: throw Refused("an import must list its migrationItems")
        val kept = items.filter { item ->
            val kind = obj(item)?.get("itemType") as? String ?: throw Refused("every migration item must name its itemType")
            kind !in policy.refusedImportItems && !(airgappedOn && kind in policy.airgappedRefusedImportItems)
        }
        if (kept.isEmpty()) {
            throw Refused(
                if (airgappedOn) "nothing left to import: plugins are not imported while airgapped is on, since their sources are fetched from the network"
                else "nothing left to import",
            )
        }
        return mutable(original).also { it["migrationItems"] = kept }
    }

    /**
     * Checks a message the panel wants to send, removes or sets what only the policy decides, and
     * returns the message to forward. `pending` holds the ids (as JSON) of server requests not yet
     * answered; answering one removes it, and an answer to anything else is refused.
     */
    fun vetOutgoing(message: Any?, pending: MutableSet<String>, prompts: PromptSource, policy: Policy = Policy.DEFAULT): JsonObject {
        val original = obj(message) ?: throw Refused("a message must be a JSON object")
        val out = mutable(original)
        out.remove("jsonrpc")
        val rawParams = out["params"]
        if (rawParams != null && obj(rawParams) == null) throw Refused("a message's params must be a JSON object")
        val method = out["method"] as? String
        val key = if (out.containsKey("id")) Json.stringify(out["id"]) else null
        if (method != null && key != null) {
            if (method !in policy.allowedRequests) throw Refused("the Ragon UI does not send $method")
            if (prompts.isBridge() && method !in policy.bridgeAllowedRequests) throw Refused("a phone bridge does not send $method")
            if (method in policy.airgappedRefusedRequests && prompts.airgappedOn(threadIdOf(out))) {
                throw Refused(
                    policy.airgappedRefusalReasons[method]
                        ?: "airgapped is on: $method fetches a plugin or a marketplace with git outside the sandbox. Run ragon airgapped default off to install one.",
                )
            }
            val params = obj(rawParams)
            if (params != null && policy.promptField in params && method !in policy.promptOpeners) {
                throw Refused("a prompt can only be chosen when a thread is started, not by $method")
            }
            if (params != null && policy.windowToolsField in params && method !in policy.promptOpeners) {
                throw Refused("window tools can only be named when a thread is started, not by $method")
            }
            if (method in policy.threadOpeners && params != null) out["params"] = vetThreadParams(policy, method, params, prompts)
            if (method == "turn/start" && params != null) {
                val turn = mutable(params)
                val threadId = turn["threadId"] as? String
                val repoCwd = threadId?.let { prompts.repoThreadCwd(it) }
                val isRepo = repoCwd != null
                val isAsk = threadId != null && prompts.scratchFolderOf(threadId) != null
                if (prompts.isBridge() || isRepo || isAsk) policy.pinnedTurnFields.forEach { turn.remove(it) }
                if (threadId != null && repoCwd != null) {
                    val readOnly = prompts.repoCheckout(repoCwd) == true
                    turn["sandboxPolicy"] =
                        if (!readOnly && !prompts.isBridge() && prompts.repoThreadFullAccess(threadId)) linkedMapOf("type" to "dangerFullAccess")
                        else turnSandboxPolicy(prompts.workspaceSandbox(threadId), readOnly)
                }
                out["params"] = turn
            }
            if (method == policy.importRequest) {
                out["params"] = vetImportParams(policy, params ?: emptyMap(), prompts.airgappedOn(null))
            }
            return out
        }
        if (method != null) {
            if (method in policy.allowedNotifications) return out
            throw Refused("the Ragon UI does not send the notification $method")
        }
        if (key != null && (out.containsKey("result") || out.containsKey("error"))) {
            if (!pending.remove(key)) throw Refused("no server request $key is waiting for an answer")
            return out
        }
        throw Refused("not a request, a notification or an answer")
    }
}
