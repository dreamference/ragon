package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.TimeUnit

/** The level `ragon airgapped --json` answered, and its source. */
data class AirgapLevel(val level: String, val source: String) {
    /** On, or no answer: this gate fails closed, as the desktop app's `countsAsOn`. */
    val countsAsOn: Boolean get() = level == "on" || source.startsWith("unknown")
}

private val UNKNOWN = AirgapLevel("off", "unknown (ragon airgapped did not answer)")

/** One `ragon airgapped --json [--thread <id>]` run in `cwd` (null: this process's folder): its stdout and exit status, null when it did not run or finish. */
typealias AirgapRun = (ragon: String, args: List<String>, cwd: File?) -> Pair<String, Int>?

/**
 * Asks `ragon airgapped --json`, the one reader every component uses (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §6.5),
 * and never reads the level itself. Mirrors `desktop/electron/src/airgapped.ts`.
 */
object AirgapReader {
    /** One JSON object whose `level` is `off` or `on`, from a run that exited 0; anything else is no answer. */
    fun parseAnswer(stdout: String?, status: Int?): AirgapLevel? {
        if (status != 0 || stdout == null) return null
        val answer = try { Json.asObject(Json.parse(stdout)) } catch (_: JsonException) { null } ?: return null
        val level = answer["level"] as? String
        if (level != "off" && level != "on") return null
        return AirgapLevel(level, answer["source"] as? String ?: "")
    }

    private fun args(thread: String?): List<String> =
        listOf("airgapped", "--json") + if (thread != null && Regex("^[A-Za-z0-9-]+$").matches(thread)) listOf("--thread", thread) else emptyList()

    val processRun: AirgapRun = { ragon, args, cwd ->
        try {
            val builder = ProcessBuilder(listOf(ragon) + args).redirectErrorStream(false)
            cwd?.let { builder.directory(it) }
            val process = builder.start()
            process.outputStream.close()
            val output = process.inputStream.bufferedReader().readText()
            if (process.waitFor(10, TimeUnit.SECONDS)) output to process.exitValue() else { process.destroyForcibly(); null }
        } catch (_: Exception) {
            null
        }
    }

    /** The level a refusal reads, asked here and in `cwd` when it exists (a project's `on` is seen): the stricter answer wins. */
    fun level(ragon: String, thread: String?, cwd: File?, run: AirgapRun = processRun): AirgapLevel {
        val places = listOf<File?>(null) + listOfNotNull(cwd?.takeIf { it.exists() })
        val answers = places.map { place -> run(ragon, args(thread), place)?.let { parseAnswer(it.first, it.second) } ?: UNKNOWN }
        return answers.firstOrNull { it.countsAsOn } ?: answers.last()
    }

    fun on(ragon: String, thread: String?, cwd: File?, run: AirgapRun = processRun): Boolean = level(ragon, thread, cwd, run).countsAsOn
}
