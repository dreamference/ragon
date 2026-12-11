package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** IE-9: the plugin's strings exist in the site's 20 languages, checked against English. */
class MessagesTest {
    private val limitButton = 40
    private val buttonKeys = setOf("restart", "accept", "decline", "openDiff", "diffNow", "diffBefore", "diffProposed", "reviewChanges", "undoTurn", "openReleasePage")

    private fun names(s: String) = Regex("\\{([A-Za-z][A-Za-z0-9_]*)\\}").findAll(s).map { it.groupValues[1] }.sorted().joinToString(",")

    /** One language row against English: missing, unknown, empty, placeholders, too-long, untranslated. */
    private fun check(code: String, row: Map<String, String>, en: Map<String, String> = Messages.table("en")): List<Pair<String, String>> {
        val issues = ArrayList<Pair<String, String>>()
        for (k in row.keys) if (k !in en) issues.add(k to "unknown")
        for ((k, base) in en) {
            val v = row[k]?.trim()
            if (v == null) { issues.add(k to "missing"); continue }
            if (v.isEmpty()) { issues.add(k to "empty"); continue }
            val bare = v.replace(Regex("\\{[A-Za-z][A-Za-z0-9_]*\\}"), "")
            if (bare.any { it == '{' || it == '}' } || names(v) != names(base)) issues.add(k to "placeholders")
            if (k in buttonKeys && v.codePointCount(0, v.length) > limitButton) issues.add(k to "too-long")
            if (code != "en" && v == base && k !in Messages.SHARED_WITH_ENGLISH) issues.add(k to "untranslated")
        }
        return issues
    }

    @Test fun theLanguageSetIsTheSitesInTheSitesOrder() {
        val site = Json.parse(File(repoRoot(), "website/src/languages.json").readText()) as List<*>
        val codes = site.map { Json.asObject(it)!!["code"] as String }
        assertEquals(codes, Messages.LANGUAGES)
        assertEquals(20, Messages.LANGUAGES.size)
        assertEquals(site.filter { Json.asObject(it)!!["dir"] == "rtl" }.map { Json.asObject(it)!!["code"] as String }.toSet(), Messages.RTL)
    }

    @Test fun everyLanguageHasEveryKeyAndTheFolderHoldsNoOther() {
        val folder = File(repoRoot(), "ide/jetbrains/core/src/main/resources/ai/dreamference/ragon/ide/i18n")
        assertEquals(Messages.LANGUAGES.map { "$it.json" }.sorted(), folder.list()!!.sorted())
        for (code in Messages.LANGUAGES) {
            val onDisk = Json.asObject(Json.parse(File(folder, "$code.json").readText()))!!
            assertTrue(onDisk.values.all { it is String }, code)
            assertEquals(onDisk, Messages.table(code), code)
            assertEquals(emptyList(), check(code, Messages.table(code)), code)
        }
    }

    private fun productionSources(root: File): List<File> =
        listOf("core", "plugin").flatMap { module ->
            File(root, "$module/src/main/kotlin").walkTopDown().filter { it.isFile && it.extension == "kt" }.toList()
        }

    @Test fun onlyTheTwoProductionSourceRootsContributeMessageKeys() {
        val root = kotlin.io.path.createTempDirectory("message-keys").toFile()
        try {
            fun source(relative: String) = File(root, relative).also {
                it.parentFile.mkdirs()
                it.createNewFile()
            }
            val core = source("core/src/main/kotlin/pkg/Core.kt")
            val plugin = source("plugin/src/main/kotlin/pkg/Panel.kt")
            source("core/src/test/kotlin/pkg/Test.kt")
            source("core/build/copy/src/main/kotlin/pkg/Old.kt")
            assertEquals(setOf(core, plugin), productionSources(root).toSet())
        } finally {
            root.deleteRecursively()
        }
    }

    @Test fun everyEnglishStringIsUsedByTheSourcesAndNoneIsLeftOver() {
        val src = File(repoRoot(), "ide/jetbrains")
        val code = productionSources(src).joinToString("\n") { it.readText() }
        for (k in Messages.KEYS) assertTrue("\"$k\"" in code, "key $k is unused")
        for (m in Regex("(?:M|Messages)\\.text\\(\"([A-Za-z]+)\"").findAll(code)) assertTrue(m.groupValues[1] in Messages.KEYS, "unknown key ${m.groupValues[1]}")
    }

    @Test fun theCheckFailsAPlantedGapBlankCopyPlaceholderAndOverlongValue() {
        val good = Messages.table("de")
        assertEquals(listOf("restart" to "missing"), check("de", good - "restart"))
        assertEquals(listOf("extra" to "unknown"), check("de", good + ("extra" to "x")))
        assertEquals(listOf("restart" to "empty"), check("de", good + ("restart" to "  ")))
        assertEquals(listOf("restart" to "untranslated"), check("de", good + ("restart" to "Restart")))
        assertEquals(listOf("starting" to "placeholders"), check("de", good + ("starting" to "Start {path}")))
        assertEquals(listOf("starting" to "placeholders"), check("de", good + ("starting" to "Start {path} ({via}) {")))
        assertEquals(listOf("accept" to "too-long"), check("de", good + ("accept" to "x".repeat(41))))
    }

    @Test fun aLocaleTagSelectsItsLanguageAndAnUnknownOneSelectsEnglish() {
        assertEquals("pt", Messages.languageOf("pt-BR"))
        assertEquals("zh", Messages.languageOf("zh_TW"))
        assertEquals("de", Messages.languageOf("de"))
        assertEquals("en", Messages.languageOf("xx"))
        assertEquals("en", Messages.languageOf(null))
        assertEquals("Connected to /a (on the PATH): s", Messages.get("en-US", "connected", "path" to "/a", "via" to "on the PATH", "server" to "s"))
        assertTrue(Messages.get("de", "connected", "path" to "/a", "via" to "v", "server" to "s").contains("/a"))
        assertEquals("nope", Messages.get("de", "nope"))
        assertEquals("Starting /a/{via} (on the PATH)", Messages.get("en", "starting", "path" to "/a/{via}", "via" to "on the PATH"))
    }
}
