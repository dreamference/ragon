package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.TimeUnit

/** `ragon`'s home folder: `$CODEX_HOME`, else `~/.ragon` (as `desktop/electron/src/bridge.ts` reads it). */
fun ragonHome(env: Map<String, String> = System.getenv(), home: String = System.getProperty("user.home")): String =
    env["CODEX_HOME"]?.takeIf { it.isNotEmpty() } ?: File(home, ".ragon").path

/**
 * Runs a command with stdin closed, stderr discarded and stdout in a temporary file, so the wait is
 * what is bounded (a pipe read would block past the timeout, and an unread stderr pipe could stall
 * the child). Returns its stdout and exit status, or null when it did not run or did not finish.
 */
fun runBounded(command: List<String>, cwd: File?, timeoutSeconds: Long): Pair<String, Int>? {
    val out = File.createTempFile("ragon-run", ".out")
    return try {
        val builder = ProcessBuilder(command)
            .redirectInput(ProcessBuilder.Redirect.from(File(if (System.getProperty("os.name").lowercase().contains("win")) "NUL" else "/dev/null")))
            .redirectOutput(out)
            .redirectError(ProcessBuilder.Redirect.DISCARD)
        cwd?.let { builder.directory(it) }
        val process = builder.start()
        if (process.waitFor(timeoutSeconds, TimeUnit.SECONDS)) out.readText() to process.exitValue() else { process.destroyForcibly(); null }
    } catch (_: Exception) {
        null
    } finally {
        out.delete()
    }
}

/** `ragon prompt show <name> --composed`, run beside the project; null when it did not give a prompt. */
fun composePrompt(ragon: String, name: String, cwd: File?, timeoutSeconds: Long = 60): String? =
    runBounded(listOf(ragon, "prompt", "show", name, "--composed"), cwd, timeoutSeconds)
        ?.takeIf { it.second == 0 && it.first.isNotBlank() }?.first

/**
 * What the editor does around one message from its panel before the policy sees it: resolve the
 * air-gap level when the message depends on it (`levelMatters`; failing closed), compose the named
 * prompt (`promptToCompose`), then hand the vetted message to the session. The same two steps the
 * desktop app's main process does, for the same reasons: vetting does not wait, so what it needs is
 * fetched first. Blocking: call it from a background thread.
 */
class EditorHost(
    private val session: AppServerSession,
    private val ragon: String,
    private val project: File?,
    private val askRoot: String = AskFolders.askRoot(ragonHome()),
    private val airgapRun: AirgapRun = AirgapReader.processRun,
    private val compose: (String, String, File?) -> String? = ::composePrompt,
) {
    /** The refusal the panel gets, or null when the message was accepted and written. */
    fun send(message: Any?): Map<String, Any?>? {
        val airgapped = if (Vetting.levelMatters(message)) {
            // A thread's own folder when the server named one (its repository's configuration counts), else the project's.
            val thread = Vetting.airgapThread(message)
            val place = thread?.let { session.placeOf(it) }?.let(::File)
            AirgapReader.on(ragon, thread, place ?: project, airgapRun)
        } else {
            false
        }
        val name = promptToCompose(message)
        val prompt = if (name != null) compose(ragon, name, project)?.let { name to it } else null
        return session.send(message, EditorPrompts(prompt, airgapped, askRoot))
    }
}
