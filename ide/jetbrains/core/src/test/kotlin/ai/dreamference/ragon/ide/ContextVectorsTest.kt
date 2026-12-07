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

    @Test fun everyVectorRendersByteForByte() {
        assertTrue(cases.size >= 13)
        for (case in cases) {
            val expected = expand(case["expected"])
            val text = if (expected is List<*>) expected.joinToString("") else expected as String
            val context = expand(case["context"]).let { ContextRenderer.fromJson(it) }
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

    @Test fun theBlockGoesInFrontOfTheFirstTextItemOfATurnStartOnly() {
        val context = IdeContext(ActiveFile(FileDescriptor("a.kt", "src/a.kt"), Range(Position(0, 0), Position(0, 0)), ""))
        val turn = Json.parse("""{"id":1,"method":"turn/start","params":{"threadId":"t","input":[{"type":"mention","name":"x","path":"/x"},{"type":"text","text":"hi","text_elements":[{"a":1}]}]}}""")
        val out = Json.asObject(ContextInjector.inject(turn, context))!!
        val input = (Json.asObject(out["params"])!!["input"] as List<*>).map { Json.asObject(it)!! }
        assertEquals("# Context from my IDE setup:\n\n## Active file: src/a.kt\n\n## My request for Codex:\nhi", input[1]["text"])
        assertEquals(emptyList<Any?>(), input[1]["text_elements"])
        assertEquals("mention", input[0]["type"])
        // the original is untouched, and other messages or no context pass through
        assertEquals("hi", ((Json.asObject(turn)!!["params"] as Map<*, *>)["input"] as List<*>).map { it as Map<*, *> }[1]["text"])
        val other = Json.parse("""{"id":2,"method":"thread/list","params":{}}""")
        assertEquals(other, ContextInjector.inject(other, context))
        assertEquals(turn, ContextInjector.inject(turn, null))
    }
}
