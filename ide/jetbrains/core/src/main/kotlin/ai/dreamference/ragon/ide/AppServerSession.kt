package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

/** What the session tells the tool window; called from reader threads. */
interface SessionListener {
    /** A notification or a server request from the app-server, after the filter. */
    fun message(message: Map<String, Any?>, generation: Int)
    /** A line from the child that is not the protocol, or one of the launcher's own stderr lines. */
    fun diagnostic(text: String)
    /** The bridge exited (it may be restarted). */
    fun exited(code: Int?)
    /** A child answered `initialize` (`answer` is its answer, or a refusal): once for every successful spawn, the first and each restart. */
    fun initialized(answer: Map<String, Any?>) {}
    /** A spawned child gave no usable answer to `initialize`; the session has stopped it. */
    fun initializeFailed(reason: String) {}
}

/** The prefix of the ids of the session's own requests. */
const val INTERNAL_ID_PREFIX = "ragon-ide-"

/** The identity the extension announces (§3.1); the IDE name travels in `name`, the plugin's version in `version`. */
data class ClientInfo(val name: String = "ragon_jetbrains", val title: String = "Ragon for JetBrains", val version: String)

/**
 * One `ragon ide-bridge --stdio` child for one project window. The bridge starts the user's
 * `ragon app-server` and runs `policy.json` (the Rust implementation `ragon web` uses) on every
 * message in both directions, so nothing here decides what may be sent: a message the policy refuses
 * is never forwarded and comes back as a refusal line. There is no other way to the app-server: when the
 * bridge cannot run (an older `ragon` without the command) the child exits and the session reports it,
 * and nothing is written anywhere else.
 */
class AppServerSession(
    private val found: Found,
    private val client: ClientInfo,
    private val listener: SessionListener,
    private val cwd: File? = null,
    private val env: Map<String, String>? = null,
    restart: RestartPolicy? = DEFAULT_RESTART,
    private val command: List<String> = bridgeCommand(found, cwd),
    private val requestTimeoutMs: Long = 30_000,
) {
    private val waiting = ConcurrentHashMap<String, CompletableFuture<Map<String, Any?>>>()
    private val ids = AtomicLong(0)
    @Volatile private var closed = false
    @Volatile private var featureGeneration: Int? = null
    @Volatile private var initializedGeneration: Int? = null

    private val child: ChildProcess = ChildProcess(
        command,
        object : ChildEvents {
            override fun line(line: String, generation: Int) {
                val message = try { Json.asObject(Json.parse(line)) } catch (_: JsonException) { null }
                if (message == null) { listener.diagnostic(line); return }
                if ("__ragonIdeFeatures" in message) {
                    if (Json.asObject(message["__ragonIdeFeatures"])?.get("jetbrains_plugin") == true) {
                        featureGeneration = generation
                    }
                    return
                }
                (message[DIAGNOSTIC] as? String)?.let { listener.diagnostic(it); return }
                deliver(message, generation)
            }

            override fun stderr(line: String) = listener.diagnostic(line)

            override fun started(generation: Int) = startHandshake(generation)

            override fun exit(code: Int?) {
                initializedGeneration = null
                val failure = IllegalStateException(
                    if (code == null) Messages.text("appServerExited")
                    else Messages.text("appServerExitedWithCode", "code" to code.toString()),
                )
                waiting.values.forEach { it.completeExceptionally(failure) }
                waiting.clear()
                listener.exited(code)
            }
        },
        env = childEnvironment(env ?: System.getenv()),
        cwd = cwd,
        restart = restart,
    )

    private fun startHandshake(generation: Int) {
        Thread({
            try {
                val answer = handshake(generation)
                if (closed || child.currentGeneration != generation || !running) return@Thread
                if (!isRefusal(answer) && answer["error"] == null) initializedGeneration = generation
                listener.initialized(answer)
            } catch (e: Exception) {
                if (!closed && child.currentGeneration == generation) {
                    listener.initializeFailed(Messages.text("initializeNoAnswer", "message" to e.message.toString()))
                }
            }
        }, "ragon-initialize").apply { isDaemon = true }.start()
    }

    private fun deliver(message: Map<String, Any?>, generation: Int) {
        if (closed || child.currentGeneration != generation) return
        val id = message["id"]
        val method = message["method"] as? String
        if ((id is String || id is Number) && method != null &&
            method != "item/commandExecution/requestApproval" && method != "item/fileChange/requestApproval"
        ) {
            write(mapOf("id" to id, "error" to mapOf("code" to -32601, "message" to "This JetBrains plugin cannot answer that request.")), generation)
        }
        if (id != null && message["method"] == null) {
            // The answer (or the refusal) to one of this session's own requests completes it; any other answer is
            // the reply to a request the panel made, and goes back to the panel.
            val own = waiting.remove(Json.stringify(id))
            if (own != null) { own.complete(message); return }
        }
        listener.message(message, generation)
    }

    val running: Boolean get() = child.running

    /** The initialized child that advertised IX4c. A replacement must advertise it again. */
    val approvalGeneration: Int?
        get() = initializedGeneration?.takeIf { it == featureGeneration && it == child.currentGeneration && running }

    /** Starts the child; nothing after `stop`: a stopped session never spawns again (a superseded start must not leave a child). */
    fun start() { if (!closed) child.start() }

    fun stop() { closed = true; child.stop() }

    /**
     * Writes one message from the tool window to the bridge, which vets it. Returns a refusal only when
     * nothing could take the message; the policy's own refusals come back as lines (`isRefusal`), with the
     * request's id, through the listener.
     */
    fun send(message: Any?, expectedGeneration: Int? = null): Map<String, Any?>? {
        // The ids of this session's own requests are its own: a panel message cannot take one, or its answer would be eaten.
        val id = Json.asObject(message)?.get("id")
        if (id is String && id.startsWith(INTERNAL_ID_PREFIX)) return refusal("the id $id is reserved")
        return write(message, expectedGeneration)
    }

    /** One account message, held by the bridge to the policy's `desktopAccount`; its answer comes through the listener. */
    fun account(message: Any?): Map<String, Any?>? = write(linkedMapOf(ACCOUNT to message))

    private fun write(message: Any?, expectedGeneration: Int? = null): Map<String, Any?>? =
        if (!child.write(message, expectedGeneration)) refusal(Messages.text("notRunning")) else null

    /** A request whose answer arrives as the future's value; a refusal completes it with the refusal. */
    fun request(method: String, params: Map<String, Any?>, expectedGeneration: Int? = null): CompletableFuture<Map<String, Any?>> =
        ask(method, params, expectedGeneration).orTimeout(requestTimeoutMs, TimeUnit.MILLISECONDS)

    /** [request] without a time limit: the child's exit ends it. */
    private fun ask(method: String, params: Map<String, Any?>, expectedGeneration: Int?): CompletableFuture<Map<String, Any?>> {
        val id = INTERNAL_ID_PREFIX + ids.incrementAndGet()
        val future = CompletableFuture<Map<String, Any?>>()
        val key = Json.stringify(id)
        synchronized(waiting) {
            if (waiting.size >= 256) return CompletableFuture.completedFuture(refusal(Messages.text("tooManyRequests")))
            waiting[key] = future
        }
        future.whenComplete { _, _ -> waiting.remove(key, future) }
        val refused = write(linkedMapOf("id" to id, "method" to method, "params" to params), expectedGeneration)
        if (refused != null) future.complete(refused)
        return future
    }

    /**
     * The start-up every client does: `initialize` with `clientInfo`, then the `initialized` notification. The
     * answer comes once the primary is there, however long that takes; meanwhile the child says what it waits for.
     */
    private fun handshake(generation: Int): Map<String, Any?> {
        val answer = ask(
            "initialize",
            linkedMapOf(
                "clientInfo" to linkedMapOf("name" to client.name, "title" to client.title, "version" to client.version),
                // Without it the app-server leaves `additionalPermissions` out of a command approval, and Accept grants them unseen.
                "capabilities" to linkedMapOf("experimentalApi" to true),
            ),
            generation,
        ).get()
        if (!isRefusal(answer) && answer["error"] == null) {
            write(linkedMapOf("method" to "initialized"), generation)
        }
        return answer
    }
}

/** The bridge's command line; the project folder is named so the bridge reads its air-gap level there. */
fun bridgeCommand(found: Found, cwd: File?): List<String> =
    listOf(found.path) + IDE_BRIDGE_ARGS + (cwd?.let { listOf("--cwd", it.path) } ?: emptyList())
