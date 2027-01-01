package ai.dreamference.ragon.ide

/**
 * A stand-in for `ragon ide-bridge --stdio`: speaks JSON lines on stdin and stdout, as the bridge does,
 * enough for the session tests. The policy itself is the Rust bridge's, tested in `ragon-rs/web`; this only
 * plays the bridge's side of the wire (answers, a refusal line, a diagnostic, an approval request).
 * `args[0]` picks a behaviour: `normal`, `die-first` (exits at once the first time, marked by the file in
 * `args[1]`), `chatty` (a stderr line, a non-JSON line and a bridge diagnostic first), `waits` (says that it
 * waits for the primary, and answers `initialize` a second later), `composer` (starts
 * threads and echoes each turn), `refuse-first-thread` (the same, but refuses the first thread),
 * `error-thread` / `error-turn` (the same, but the app-server answers `thread/start` / `turn/start` with a
 * JSON-RPC error and its reason), `late-refusal` (the refusal of `feedback/upload` comes after six seconds)
 * or `die` (exits at once, every time).
 */
object StandInServer {
    const val SERVER_REASON = "no model is loaded on this node"

    @JvmStatic
    fun main(args: Array<String>) {
        val mode = args.getOrElse(0) { "normal" }
        if (mode == "die-first") {
            val marker = java.io.File(args[1])
            if (!marker.exists()) { marker.writeText("x"); System.exit(3) }
        }
        if (mode == "die") System.exit(3)
        if (mode == "chatty") {
            System.err.println("waiting for the model server")
            println("not json at all")
            println(Json.stringify(obj(DIAGNOSTIC to "bridge says hello")))
        }
        val composer = mode in setOf("composer", "refuse-first-thread", "error-thread", "error-turn")
        if (mode == "ide-features" || composer) {
            val value = when (args.getOrNull(1)) {
                "true" -> true
                "false" -> false
                else -> if (composer) true else "true"
            }
            println(Json.stringify(obj("__ragonIdeFeatures" to obj("jetbrains_plugin" to value))))
            System.out.flush()
        }
        val reader = System.`in`.bufferedReader()
        var starts = 0
        while (true) {
            val line = reader.readLine() ?: break
            val message = Json.asObject(Json.parse(line)) ?: continue
            val id = message["id"]
            when {
                message.containsKey(ACCOUNT) -> println(Json.stringify(obj(ACCOUNT to message[ACCOUNT])))
                message["method"] == "initialize" -> {
                    if (mode == "waits") {
                        System.err.println("⏳ Waiting for the primary (spark-1), which does not answer")
                        Thread.sleep(1_000)
                    }
                    val info = Json.asObject(Json.asObject(message["params"])?.get("clientInfo"))
                    println(Json.stringify(obj("id" to id, "result" to obj("userAgent" to "stand-in", "echoedClient" to info?.get("name"),
                        "echoedCapabilities" to Json.asObject(message["params"])?.get("capabilities")))))
                }
                message["method"] == "initialized" -> println(Json.stringify(obj("method" to "stand-in/initialized-seen", "params" to obj())))
                // As on a loaded machine: the refusal is late by more than the five seconds the test once allowed.
                mode == "late-refusal" && message["method"] == "feedback/upload" -> {
                    Thread.sleep(6_000)
                    println(Json.stringify(obj(FAILED to "the Ragon UI does not send feedback/upload", "id" to id)))
                }
                message["method"] == "feedback/upload" -> println(Json.stringify(obj(FAILED to "the Ragon UI does not send feedback/upload", "id" to id)))
                message["method"] == "thread/read" -> println(Json.stringify(obj("id" to id, "error" to obj("code" to -32000L, "message" to "no"))))
                mode == "error-thread" && message["method"] == "thread/start" ||
                    mode == "error-turn" && message["method"] == "turn/start" ->
                    println(Json.stringify(obj("id" to id, "error" to obj("code" to -32000L, "message" to SERVER_REASON))))
                composer && message["method"] == "thread/start" -> {
                    starts++
                    println(Json.stringify(obj("method" to "stand-in/thread", "params" to message["params"])))
                    if (mode == "refuse-first-thread" && starts == 1) println(Json.stringify(obj("id" to id, FAILED to "refused")))
                    else println(Json.stringify(obj("id" to id, "result" to obj("thread" to obj("id" to "thread-$starts")))))
                }
                message["method"] == "turn/start" -> {
                    if (composer) println(Json.stringify(obj("method" to "stand-in/turn", "params" to message["params"])))
                    if (composer) {
                        val threadId = Json.asObject(message["params"])?.get("threadId")
                        println(Json.stringify(obj("method" to "turn/started", "params" to obj("threadId" to threadId, "turn" to obj("id" to "turn-1")))))
                    }
                    println(Json.stringify(obj("id" to id, "result" to obj("turn" to obj("id" to "turn-1")))))
                    if (mode == "unsupported-request") {
                        println(Json.stringify(obj("id" to "input-1", "method" to "item/tool/requestUserInput", "params" to obj())))
                    }
                    println(Json.stringify(obj("id" to "approve-1", "method" to "item/commandExecution/requestApproval", "params" to obj("threadId" to "t1"))))
                }
                composer && message["method"] == "turn/interrupt" -> {
                    val params = Json.asObject(message["params"])
                    println(Json.stringify(obj("method" to "stand-in/interrupt", "params" to params)))
                    println(Json.stringify(obj("id" to id, "result" to obj())))
                    println(Json.stringify(obj("method" to "turn/completed", "params" to obj(
                        "threadId" to params?.get("threadId"), "turn" to obj("id" to params?.get("turnId")),
                    ))))
                }
                message["method"] == null && id == "input-1" -> println(Json.stringify(obj("method" to "stand-in/unsupported-answered", "params" to message)))
                message["method"] == null && id == "approve-1" -> println(Json.stringify(obj("method" to "stand-in/approval-answered", "params" to obj("result" to message["result"]))))
                else -> println(Json.stringify(obj("id" to id, "result" to obj("ok" to true))))
            }
            System.out.flush()
        }
    }
}
