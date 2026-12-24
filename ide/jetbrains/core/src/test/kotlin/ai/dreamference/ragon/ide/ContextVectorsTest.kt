package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Runs the shared context vectors the VS Code extension runs (`ide/vscode/test/vectors/context.json`). */
class ContextVectorsTest {
    /** `{"repeat": [x, n]}` stands for x n times; strings repeat, other values copy. */
    private fun expand(value: Any?): Any? = when {
        value is List<*> -> value.map(::expand)
        value is Map<*, *> && "repeat" in value -> {
            val pair = value["repeat"] as List<*>
            var inner = expand(pair[0])
            val count = (pair[1] as Number).toInt()
            if (inner is List<*> && inner.all { it is String }) inner = inner.joinToString("")
            if (inner is String) inner.repeat(count) else List(count) { Json.copy(inner) }
        }
        value is Map<*, *> -> value.entries.associate { (k, v) -> k as String to expand(v) }
        else -> value
    }

    private val cases: List<Map<String, Any?>> by lazy {
        val file = File(repoRoot(), "ide/vscode/test/vectors/context.json")
        @Suppress("UNCHECKED_CAST")
        (Json.asObject(Json.parse(file.readText()))!!["cases"] as List<Map<String, Any?>>)
    }

    /** Reads a context from the vectors' JSON shape. */
    private fun fromJson(value: Any?): IdeContext {
        val o = Json.asObject(value)!!
        fun pos(v: Any?) = Json.asObject(v)!!.let { Position((it["line"] as Number).toInt(), (it["character"] as Number).toInt()) }
        fun range(v: Any?) = Json.asObject(v)!!.let { Range(pos(it["start"]), pos(it["end"])) }
        fun desc(v: Any?) = Json.asObject(v)!!.let { FileDescriptor(it["label"] as String, it["path"] as String) }
        val active = Json.asObject(o["activeFile"])?.let {
            ActiveFile(desc(it["descriptor"]), range(it["selection"]), it["activeSelectionContent"] as String, (it["selections"] as List<*>).map(::range))
        }
        val tabs = (o["openTabs"] as List<*>).map(::desc)
        val diags = (o["diagnostics"] as List<*>).map {
            val d = Json.asObject(it)!!
            DiagnosticLine(d["path"] as String, (d["line"] as Number).toInt(), (d["character"] as Number).toInt(),
                if (d["severity"] == "error") Severity.ERROR else Severity.WARNING, d["source"] as String, d["message"] as String)
        }
        return IdeContext(active, tabs, diags)
    }

    @Test fun everyVectorRendersByteForByte() {
        assertTrue(cases.size >= 13)
        for (case in cases) {
            val expected = expand(case["expected"])
            val text = if (expected is List<*>) expected.joinToString("") else expected as String
            val context = expand(case["context"]).let { fromJson(it) }
            assertEquals(text, ContextRenderer.apply(context, case["request"] as String), case["name"] as String)
        }
    }

    @Test fun nothingToSayRendersNoBlock() {
        assertNull(ContextRenderer.render(IdeContext(null)))
        assertEquals("plain", ContextRenderer.apply(null, "plain"))
    }

    @Test fun diagnosticsAreErrorsFirstOnOneLineEach() {
        val context = IdeContext(null, emptyList(), listOf(
            DiagnosticLine("a.kt", 0, 0, Severity.WARNING, "", "w"),
            DiagnosticLine("a.kt", 4, 2, Severity.ERROR, "kotlin", "bad\n  thing"),
        ))
        assertEquals("# Context from my IDE setup:\n\n## Diagnostics:\n- a.kt:5:3 error kotlin: bad thing\n- a.kt:1:1 warning: w\n", ContextRenderer.render(context))
    }
}
