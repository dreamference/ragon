package ai.dreamference.ragon.ide

import java.io.File

/** The repository root: the Gradle test task passes it, so the tests read the same policy and vectors as every other implementation. */
fun repoRoot(): File = File(System.getProperty("ragon.repo") ?: error("ragon.repo is not set")).canonicalFile

fun obj(vararg pairs: Pair<String, Any?>): JsonObject = LinkedHashMap<String, Any?>().also { m -> pairs.forEach { (k, v) -> m[k] = v } }

/** A prompt source with nothing recorded: no Ask or repository thread, air-gap off. */
open class PlainPrompts : PromptSource {
    override fun composed(name: String) = "PROMPT:$name"
    override fun newScratchFolder() = "SCRATCH/1"
    override fun scratchFolderOf(threadId: String): String? = null
    override fun airgappedOn(threadId: String?) = false
    override fun repoCheckout(cwd: String): Boolean? = null
    override fun repoThreadCwd(threadId: String): String? = null
    override fun repoThreadFullAccess(threadId: String) = false
    override fun isBridge() = false
}
