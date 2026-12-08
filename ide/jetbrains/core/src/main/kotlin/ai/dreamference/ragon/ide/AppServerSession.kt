package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

/** What the session tells the tool window; called from reader threads. */
interface SessionListener {
    /** A notification or a server request from the app-server, after the filter. */
    fun message(message: Map<String, Any?>)
    /** A line from the child that is not the protocol, or one of the launcher's own stderr lines. */
    fun diagnostic(text: String)
    /** The child exited (it may be restarted). */
    fun exited(code: Int?)
    /** A restarted child answered `initialize` again (`answer` is its answer, or a refusal); the first start is `handshake`'s. */
    fun reconnected(answer: Map<String, Any?>) {}
}

/** The identity the extension announces (§3.1); the IDE name travels in `name`, the plugin's version in `version`. */
data class ClientInfo(val name: String = "ragon_jetbrains", val title: String = "Ragon for JetBrains", val version: String)

/**
 * One `ragon app-server` child for one project window, with the policy filter between the tool
 * window and the child in both directions. A request the filter refuses is answered at once with the
 * refusal, as the desktop app answers its window; an answer to a request the server is not waiting
 * on never reaches the child.
 */
class AppServerSession(
    private val found: Found,
    private val client: ClientInfo,
    private val listener: SessionListener,
    private val prompts: () -> PromptSource,
    private val cwd: File? = null,
    private val env: Map<String, String>? = null,
    restart: RestartPolicy? = DEFAULT_RESTART,
    private val command: List<String> = listOf(found.path) + APP_SERVER_ARGS,
) {
    private val filter = PolicyFilter()
    private val waiting = ConcurrentHashMap<String, CompletableFuture<Map<String, Any?>>>()
    private val ids = AtomicLong(0)
    @Volatile private var everStarted = false

    private val child = ChildProcess(
        command,
        object : ChildEvents {
            override fun line(line: String) {
                when (val result = filter.fromServer(line)) {
                    null -> Unit
                    is FromServer.ProtocolError -> listener.diagnostic(result.line)
                    is FromServer.Deliver -> deliver(result.message)
                }
            }

            override fun stderr(line: String) = listener.diagnostic(line)

            override fun started() {
                // A child after the first is a restart: it knows nothing of this client until `initialize` is sent again.
                if (!everStarted) { everStarted = true; return }
                Thread({
                    try {
                        listener.reconnected(handshake())
                    } catch (e: Exception) {
                        listener.diagnostic("no answer to initialize after the restart: ${e.message}")
                    }
                }, "ragon-reinitialize").apply { isDaemon = true }.start()
            }

            // A spawn that threw still counts as the first start: the child that comes after it knows nothing of this client either.
            override fun spawnFailed() { everStarted = true }

            override fun exit(code: Int?) {
                filter.reset()
                val failure = IllegalStateException("ragon app-server exited" + (code?.let { " with code $it" } ?: ""))
                waiting.values.forEach { it.completeExceptionally(failure) }
                waiting.clear()
                listener.exited(code)
            }
        },
        env = childEnvironment(env ?: System.getenv()),
        cwd = cwd,
        restart = restart,
    )

    private fun deliver(message: Map<String, Any?>) {
        val id = message["id"]
        if (id != null && message["method"] == null) {
            waiting.remove(Json.stringify(id))?.complete(message)
            return
        }
        listener.message(message)
    }

    val running: Boolean get() = child.running

    /** The folder the server named for a thread, where its air-gap level is read; null when unknown. */
    fun placeOf(threadId: String): String? = filter.placeOf(threadId)

    /** One account message from the panel, held to the fields the policy names. */
    fun account(message: Any?): AccountAnswer = filter.account(message)

    fun start() = child.start()

    fun stop() = child.stop()

    /**
     * Vets and writes one message from the tool window. A refused message returns its refusal and
     * writes nothing; an accepted one returns null.
     */
    fun send(message: Any?, source: PromptSource = prompts()): Map<String, Any?>? =
        when (val vetted = filter.fromPanel(message, source)) {
            is FromPanel.Refuse -> vetted.refusal
            is FromPanel.Send -> {
                if (!child.write(vetted.message)) refusal("ragon app-server is not running") else null
            }
        }

    /** A request whose answer arrives as the future's value; a refusal completes it with the refusal. */
    fun request(method: String, params: Map<String, Any?>, source: PromptSource = prompts()): CompletableFuture<Map<String, Any?>> {
        val id = ids.incrementAndGet()
        val future = CompletableFuture<Map<String, Any?>>()
        waiting[Json.stringify(id)] = future
        val refused = send(linkedMapOf("id" to id, "method" to method, "params" to params), source)
        if (refused != null) {
            waiting.remove(Json.stringify(id))
            future.complete(refused)
        }
        return future
    }

    /** The start-up every client does: `initialize` with `clientInfo`, then the `initialized` notification. */
    fun handshake(timeoutSeconds: Long = 30): Map<String, Any?> {
        val answer = request(
            "initialize",
            linkedMapOf("clientInfo" to linkedMapOf("name" to client.name, "title" to client.title, "version" to client.version)),
        ).get(timeoutSeconds, TimeUnit.SECONDS)
        if (!isRefusal(answer) && answer["error"] == null) {
            send(linkedMapOf("method" to "initialized"))
        }
        return answer
    }
}
