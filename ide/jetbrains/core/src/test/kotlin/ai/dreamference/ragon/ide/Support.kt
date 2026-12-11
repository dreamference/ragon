package ai.dreamference.ragon.ide

import java.io.File

/** The repository root: the Gradle test task passes it, so the tests read the same policy and vectors as every other implementation. */
fun repoRoot(): File = File(System.getProperty("ragon.repo") ?: error("ragon.repo is not set")).canonicalFile

fun obj(vararg pairs: Pair<String, Any?>): JsonObject = LinkedHashMap<String, Any?>().also { m -> pairs.forEach { (k, v) -> m[k] = v } }
