package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.TimeUnit

/** `ragon`'s home folder: `$CODEX_HOME`, else `~/.ragon` (as `desktop/electron/src/bridge.ts` reads it). */
fun ragonHome(env: Map<String, String> = System.getenv(), home: String = System.getProperty("user.home")): String =
    env["CODEX_HOME"]?.takeIf { it.isNotEmpty() } ?: File(home, ".ragon").path

/** `ragon prompt show <name> --composed`, run beside the project; null when it did not give a prompt. */
fun composePrompt(ragon: String, name: String, cwd: File?, timeoutSeconds: Long = 60): String? =
    try {
        val builder = ProcessBuilder(ragon, "prompt", "show", name, "--composed")
        cwd?.let { builder.directory(it) }
        val process = builder.start()
        process.outputStream.close()
        val output = process.inputStream.bufferedReader().readText()
        if (process.waitFor(timeoutSeconds, TimeUnit.SECONDS) && process.exitValue() == 0 && output.isNotBlank()) output
        else { process.destroyForcibly(); null }
    } catch (_: Exception) {
        null
    }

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
            AirgapReader.on(ragon, Vetting.airgapThread(message), project, airgapRun)
        } else {
            false
        }
        val name = promptToCompose(message)
        val prompt = if (name != null) compose(ragon, name, project)?.let { name to it } else null
        return session.send(message, EditorPrompts(prompt, airgapped, askRoot))
    }
}
