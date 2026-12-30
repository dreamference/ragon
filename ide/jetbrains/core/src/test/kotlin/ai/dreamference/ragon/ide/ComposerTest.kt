package ai.dreamference.ragon.ide

import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import kotlin.test.AfterTest
import kotlin.test.BeforeTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import org.testng.annotations.Test as TestNg
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** The composer against a stand-in bridge that echoes each thread and turn it receives. */
class ComposerTest {
    private val selection = Range(Position(0, 0), Position(0, 3))
    private val context = IdeContext(ActiveFile(FileDescriptor("a.kt", "src/a.kt"), selection, "abc", listOf(selection)))
    private val messages = CopyOnWriteArrayList<Map<String, Any?>>()
    private val initialized = CopyOnWriteArrayList<Map<String, Any?>>()
    private val sessions = ArrayList<AppServerSession>()

    private val listener = object : SessionListener {
        override fun message(message: Map<String, Any?>, generation: Int) { messages.add(message) }
        override fun diagnostic(text: String) {}
        override fun exited(code: Int?) {}
        override fun initialized(answer: Map<String, Any?>) { initialized.add(answer) }
    }

    @BeforeTest fun reset() { messages.clear(); initialized.clear() }
    @AfterTest fun tearDown() { sessions.forEach { it.stop() }; sessions.clear() }

    private fun awaitUntil(what: String, condition: () -> Boolean) {
        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(20)
        while (!condition()) {
            check(System.nanoTime() < end) { "timed out waiting for $what" }
            Thread.sleep(20)
        }
    }

    private fun open(mode: String): AppServerSession {
        val java = File(System.getProperty("java.home"), "bin/java").path
        val command = listOf(java, "-cp", System.getProperty("java.class.path"), "ai.dreamference.ragon.ide.StandInServer", mode)
        val s = AppServerSession(Found(java, FoundVia.SETTING), ClientInfo(version = "0"), listener, restart = null, command = command)
        sessions.add(s)
        s.start()
        awaitUntil("initialize") { initialized.isNotEmpty() }
        return s
    }

    private fun seen(method: String) = messages.filter { it["method"] == method }.map { Json.asObject(it["params"])!! }
    private fun text(turn: Map<String, Any?>) = Json.asObject((turn["input"] as List<*>).single())!!["text"]

    @Test fun switchedOffNeverReadsTheEditor() {
        val composer = ComposerContext(false)
        assertNull(composer.capture { error("the editor was read") })
        composer.enabled = true
        assertEquals(context, composer.capture { context })
        assertTrue(ComposerContext().enabled)
    }

    @Test fun theFirstSendStartsTheThreadAndLaterSendsReuseIt() {
        val s = open("composer")
        val conversation = Conversation(s, s.approvalGeneration!!, "/work/repo")
        assertNull(conversation.submit("first", context))
        assertNull(conversation.submit("second", null))
        awaitUntil("both turns") { seen("stand-in/turn").size == 2 }
        assertEquals(listOf<Any?>("/work/repo"), seen("stand-in/thread").map { it["cwd"] })
        val (first, second) = seen("stand-in/turn")
        assertEquals("thread-1", first["threadId"])
        assertEquals("thread-1", second["threadId"])
        assertEquals("# Context from my IDE setup:\n\n## Active file: src/a.kt\n\n## Active selection of the file:\nabc\n## My request for Codex:\nfirst", text(first))
        assertEquals("second", text(second))
    }

    @TestNg(expectedExceptions = [AssertionError::class], expectedExceptionsMessageRegExp = ".*bug #6473.*")
    fun stopInterruptsOnlyTheRunningTurn() {
        val s = open("composer")
        val conversation = Conversation(s, s.approvalGeneration!!)
        assertNull(conversation.submit("first", null))
        awaitUntil("turn started") { seen("turn/started").isNotEmpty() }

        // Expected failure, bug #6473: the running conversation has no Stop action.
        val stop = assertNotNull(
            conversation.javaClass.methods.singleOrNull { it.name == "interruptTurn" },
            "the running conversation has no Stop action (bug #6473)",
        )
        val event = conversation.javaClass.getMethod("acceptTurnEvent", Map::class.java)
        event.invoke(conversation, messages.single { it["method"] == "turn/started" })
        stop.invoke(conversation, "turn-1")
        awaitUntil("interrupt request") { seen("stand-in/interrupt").isNotEmpty() }
        assertEquals(mapOf("threadId" to "thread-1", "turnId" to "turn-1"), seen("stand-in/interrupt").single())
    }

    @Test fun aRefusedThreadSendsNoTurnAndTheRetryWorks() {
        val s = open("refuse-first-thread")
        val conversation = Conversation(s, s.approvalGeneration!!)
        assertTrue(isRefusal(conversation.submit("first", null)))
        assertNull(conversation.submit("retry", null))
        awaitUntil("the retry") { seen("stand-in/turn").isNotEmpty() }
        assertEquals(listOf<Any?>("retry"), seen("stand-in/turn").map(::text))
        assertEquals("thread-2", seen("stand-in/turn").single()["threadId"])
    }

    @Test fun aConversationOfAnEarlierChildIsRefused() {
        val s = open("composer")
        assertTrue(isRefusal(Conversation(s, s.approvalGeneration!! - 1).submit("late", context)))
        assertNull(Conversation(s, s.approvalGeneration!!).submit("now", null))
        awaitUntil("the current turn") { seen("stand-in/turn").isNotEmpty() }
        assertEquals(listOf<Any?>("now"), seen("stand-in/turn").map(::text))
    }

    @Test fun aBlankMessageSendsNothing() {
        val s = open("composer")
        assertNull(Conversation(s, s.approvalGeneration!!).submit("  \n", context))
        assertTrue(seen("stand-in/thread").isEmpty())
    }

    private class Editor(val selection: Boolean)

    @Test fun onlyTheSelectedEditorAndVisibleOnesWithASelectionAreSources() {
        val active = Editor(false)
        val split = Editor(true)
        val plain = Editor(false)
        assertEquals(listOf(active, split), ContextSources.select(active, listOf(active, split, plain)) { it.selection })
        assertEquals(listOf(split), ContextSources.select(null, listOf(split, plain)) { it.selection })
    }

    @Test fun pathsAreRelativeToTheThreadsFolderOrWhole() {
        assertEquals("mod/src/a.kt", ContextSources.displayPath("/work/repo/mod/src/a.kt", "/work/repo"))
        assertEquals("a.kt", ContextSources.displayPath("C:/work/a.kt", "C:/work/"))
        assertEquals("/work/repo2/a.kt", ContextSources.displayPath("/work/repo2/a.kt", "/work/repo"))
        assertEquals("/x/a.kt", ContextSources.displayPath("/x/a.kt", null))
    }
}
