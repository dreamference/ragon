package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Messages as M
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.fileEditor.OpenFileDescriptor
import com.intellij.openapi.project.Project
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.openapi.vfs.LocalFileSystem
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.testFramework.TestApplicationManager
import org.testng.SkipException
import java.awt.Component
import java.awt.Container
import java.io.File
import java.nio.file.Files
import javax.swing.JButton
import javax.swing.JCheckBox
import javax.swing.JTextArea
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue
import kotlin.test.fail

/**
 * The tool window's own controls, pressed as the user presses them, over the real project service and
 * a child that plays `ragon ide-bridge --stdio` in a few lines of shell and keeps every line it got.
 */
class RagonPanelTest {
    private val bridge = """
        #!/usr/bin/env bash
        say() { printf '%s\n' "${'$'}1"; }
        say '{"__ragonIdeFeatures":{"jetbrains_plugin":true}}'
        turns=0
        while IFS= read -r line; do
            printf '%s\n' "${'$'}line" >> "${'$'}0.seen"
            id=${'$'}(printf '%s' "${'$'}line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
            case "${'$'}line" in
                *'"method":"initialize"'*) say "{\"id\":\"${'$'}id\",\"result\":{}}" ;;
                *'"method":"thread/start"'*) say "{\"id\":\"${'$'}id\",\"result\":{\"thread\":{\"id\":\"thread-1\"}}}" ;;
                *'"method":"turn/interrupt"'*)
                    say "{\"id\":\"${'$'}id\",\"result\":{}}"
                    say "{\"method\":\"turn/completed\",\"params\":{\"threadId\":\"thread-1\",\"turn\":{\"id\":\"turn-${'$'}turns\"}}}" ;;
                *'"method":"turn/start"'*)
                    case "${'$'}line" in *please-refuse*) say "{\"id\":\"${'$'}id\",\"__ragonFailed\":\"the policy refuses this message\"}"; continue ;; esac
                    turns=${'$'}((turns + 1))
                    turn="\"threadId\":\"thread-1\",\"turn\":{\"id\":\"turn-${'$'}turns\"}"
                    say "{\"method\":\"turn/started\",\"params\":{${'$'}turn}}"
                    say "{\"id\":\"${'$'}id\",\"result\":{}}"
                    case "${'$'}line" in
                        *please-answer*)
                            say '{"method":"item/agentMessage/delta","params":{"threadId":"thread-1","itemId":"m1","delta":"The answer is "}}'
                            say '{"method":"item/agentMessage/delta","params":{"threadId":"thread-1","itemId":"m1","delta":"forty-two."}}'
                            say "{\"method\":\"turn/completed\",\"params\":{${'$'}turn}}" ;;
                        *please-fail*)
                            say '{"method":"error","params":{"threadId":"thread-1","error":{"message":"the model server went away"}}}'
                            say "{\"method\":\"turn/completed\",\"params\":{${'$'}turn}}" ;;
                    esac ;;
            esac
        done
    """.trimIndent() + "\n"

    /** The window's controls, found by what the user sees. */
    private class Window(val panel: RagonPanel, val seen: File) {
        private fun all(c: Component): List<Component> = listOf(c) + (c as? Container)?.components.orEmpty().flatMap(::all)
        private inline fun <reified T : Component> find(noinline match: (T) -> Boolean): T =
            all(panel).filterIsInstance<T>().single(match)
        val send = find<JButton> { it.text == M.text("send") }
        val stop = find<JButton> { it.text == M.text("stopTurn") }
        val input = find<JTextArea> { it.isEditable }
        val log = find<JTextArea> { !it.isEditable }
        val context = find<JCheckBox> { it.text == M.text("editorContext") }
        fun sent(method: String): List<String> =
            if (seen.exists()) seen.readLines().filter { "\"method\":\"$method\"" in it } else emptyList()
    }

    private fun <T : Any> onUi(block: () -> T): T {
        var result: T? = null
        var failure: Throwable? = null
        ApplicationManager.getApplication().invokeAndWait { try { result = block() } catch (e: Throwable) { failure = e } }
        failure?.let { throw it }
        return result!!
    }

    private fun await(what: String, seconds: Int = 20, done: () -> Boolean) {
        val end = System.nanoTime() + seconds * 1_000_000_000L
        while (!onUi(done)) {
            if (System.nanoTime() > end) fail("timed out waiting for $what")
            Thread.sleep(20)
        }
    }

    private fun Window.press(text: String) = onUi { input.text = text; send.doClick() }

    @Test
    fun theSendButtonSendsTheBoxAndTheAnswerOrItsFailureIsShown() = withWindow { _, window ->
        window.press("please-answer")
        await("the answer") { "The answer is forty-two." in window.log.text }
        assertEquals(1, window.sent("turn/start").size)
        assertTrue("please-answer" in window.sent("turn/start").single())
        assertTrue("> please-answer" in onUi { window.log.text }, "what was asked stands above the answer")
        await("the box cleared") { window.input.text.isEmpty() && window.send.isEnabled }

        window.press("please-fail")
        await("the turn's failure") { "the model server went away" in window.log.text }
    }

    @Test
    fun aRefusedMessageStaysInTheBoxAndTheReasonIsShown() = withWindow { _, window ->
        window.press("please-refuse")
        await("the reason") { "the policy refuses this message" in window.log.text }
        await("the button usable again") { window.send.isEnabled }
        assertEquals("please-refuse", onUi { window.input.text })
    }

    @Test
    fun theStopButtonInterruptsTheRunningTurn() = withWindow { _, window ->
        assertFalse(onUi { window.stop.isEnabled }, "nothing runs yet")
        window.press("please-take-your-time")
        await("the Stop button") { window.stop.isEnabled }
        onUi { window.stop.doClick() }
        await("the interrupt") { window.sent("turn/interrupt").isNotEmpty() }
        val interrupt = window.sent("turn/interrupt").single()
        assertTrue("\"threadId\":\"thread-1\"" in interrupt && "\"turnId\":\"turn-1\"" in interrupt, interrupt)
        await("the turn over") { !window.stop.isEnabled }
    }

    @Test
    fun theSelectionInTheEditorGoesWithTheMessageUntilTheSwitchIsOff() = withWindow { project, window ->
        val file = File(project.basePath!!, "notes.txt")
        val found = assertNotNull(LocalFileSystem.getInstance().refreshAndFindFileByPath(file.path))
        onUi {
            val editor = assertNotNull(FileEditorManager.getInstance(project).openTextEditor(OpenFileDescriptor(project, found), true))
            editor.selectionModel.setSelection(6, 10)
        }
        window.press("please-answer")
        await("the first turn") { window.sent("turn/start").size == 1 && window.send.isEnabled && window.input.text.isEmpty() }
        val with = window.sent("turn/start").single()
        assertTrue("## Active file: notes.txt" in with, with)
        assertTrue("## Active selection of the file:\\nbeta\\n" in with, with)
        assertTrue("## My request for Codex:\\nplease-answer\"" in with, with)

        onUi { window.context.doClick() }
        window.press("please-answer")
        await("the second turn") { window.sent("turn/start").size == 2 }
        val without = window.sent("turn/start").last()
        assertTrue("please-answer" in without && "notes.txt" !in without && "beta" !in without, without)
    }

    private fun withWindow(test: (Project, Window) -> Unit) {
        if (System.getProperty("os.name").startsWith("Windows")) throw SkipException("the stand-in bridge is a shell script")
        TestApplicationManager.getInstance()
        val app = ApplicationManager.getApplication()
        val directory = Files.createTempDirectory("ragon-panel").toFile().canonicalFile
        val settings = RagonSettings.getInstance()
        val before = settings.executable
        try {
            val script = directory.resolve("ragon").apply { writeText(bridge); setExecutable(true) }
            directory.resolve("notes.txt").writeText("alpha beta gamma\n")
            settings.executable = script.path
            val projects = ProjectManagerEx.getInstanceEx()
            val project = assertNotNull(projects.openProject(directory.toPath(), OpenProjectTask {
                isNewProject = true
                runConfigurators = false
            }))
            try {
                val service = project.getService(RagonProjectService::class.java)
                service.composer.enabled = true
                val panel = onUi { RagonPanel(service) }
                try {
                    val window = onUi { Window(panel, File(script.path + ".seen")) }
                    service.ensureStarted()
                    await("the window ready to send", 60) { window.send.isEnabled }
                    test(project, window)
                } finally {
                    app.invokeAndWait { panel.dispose() }
                }
            } finally {
                app.invokeAndWait { projects.forceCloseProject(project) }
            }
        } finally {
            settings.executable = before
            directory.deleteRecursively()
        }
    }
}
