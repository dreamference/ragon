package ai.dreamference.ragon.ide

/**
 * A stand-in for `ragon app-server`: speaks JSON lines on stdin and stdout, as the real one does,
 * enough for the session tests. `args[0]` picks a behaviour: `normal`, `die-first` (exits at once the
 * first time, marked by the file in `args[1]`) or `chatty` (a stderr line and a non-JSON line first).
 */
object StandInServer {
    @JvmStatic
    fun main(args: Array<String>) {
        val mode = args.getOrElse(0) { "normal" }
        if (mode == "die-first") {
            val marker = java.io.File(args[1])
            if (!marker.exists()) { marker.writeText("x"); System.exit(3) }
        }
        if (mode == "chatty") {
            System.err.println("waiting for the model server")
            println("not json at all")
        }
        val reader = System.`in`.bufferedReader()
        while (true) {
            val line = reader.readLine() ?: break
            val message = Json.asObject(Json.parse(line)) ?: continue
            val id = message["id"]
            when (message["method"]) {
                "initialize" -> {
                    val info = Json.asObject(Json.asObject(message["params"])?.get("clientInfo"))
                    println(Json.stringify(obj("id" to id, "result" to obj("userAgent" to "stand-in", "echoedClient" to info?.get("name")))))
                }
                "thread/read" -> println(Json.stringify(obj("id" to id, "error" to obj("code" to -32000L, "message" to "no"))))
                "initialized" -> println(Json.stringify(obj("method" to "stand-in/initialized-seen", "params" to obj())))
                "turn/start" -> {
                    println(Json.stringify(obj("id" to id, "result" to obj("turn" to obj("id" to "turn-1")))))
                    println(Json.stringify(obj("id" to "approve-1", "method" to "item/commandExecution/requestApproval", "params" to obj("threadId" to "t1"))))
                }
                null -> if (id == "approve-1") println(Json.stringify(obj("method" to "stand-in/approval-answered", "params" to obj("result" to message["result"]))))
                else -> println(Json.stringify(obj("id" to id, "result" to obj("ok" to true))))
            }
            System.out.flush()
        }
    }
}
