package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ContextChip
import ai.dreamference.ragon.ide.Json
import ai.dreamference.ragon.ide.Messages
import com.intellij.diff.DiffDialogHints
import com.intellij.diff.DiffManager
import com.intellij.diff.DiffRequestPanel
import com.intellij.diff.chains.DiffRequestChain
import com.intellij.diff.merge.MergeRequest
import com.intellij.diff.requests.DiffRequest
import com.intellij.diff.util.DiffUserDataKeys
import com.intellij.ide.impl.OpenProjectTask
import com.intellij.openapi.Disposable
import com.intellij.openapi.actionSystem.AnAction
import com.intellij.openapi.actionSystem.ex.ActionUtil
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.fileEditor.FileEditorManager
import com.intellij.openapi.fileEditor.OpenFileDescriptor
import com.intellij.openapi.project.Project
import com.intellij.openapi.project.ex.ProjectManagerEx
import com.intellij.openapi.util.Disposer
import com.intellij.openapi.util.SystemInfo
import com.intellij.openapi.vfs.LocalFileSystem
import com.intellij.testFramework.TestActionEvent
import com.intellij.testFramework.TestApplicationManager
import com.intellij.testFramework.replaceService
import org.testng.SkipException
import java.awt.Component
import java.awt.Container
import java.awt.Window
import java.io.File
import java.nio.file.Files
import javax.swing.JCheckBox
import javax.swing.JLabel
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/**
 * The toolbar of the diff windows as the plugin installs it, in a headless IDE: the project's own service talks to a
 * stand-in bridge, opens the windows, and what the toolbar's actions send is read where the bridge reads it.
 */
class DiffToolbarTest {
    /** Keeps the windows the plugin opens; the IDE would draw them. */
    private class Windows : DiffManager() {
        val opened = ArrayList<DiffRequest>()
        override fun showDiff(project: Project?, request: DiffRequest) { opened.add(request) }
        override fun showDiff(project: Project?, request: DiffRequest, hints: DiffDialogHints) { opened.add(request) }
        override fun showDiff(project: Project?, requests: DiffRequestChain, hints: DiffDialogHints) = error("not used")
        override fun createRequestPanel(project: Project?, parent: Disposable, window: Window?): DiffRequestPanel = error("not used")
        override fun showMerge(project: Project?, request: MergeRequest) = error("not used")
    }

    private val diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"
    private val ids = mapOf<String, Any?>("threadId" to "t1", "turnId" to "u1", "itemId" to "i1")
    private fun change(path: String) = mapOf("path" to path, "kind" to mapOf("type" to "update"), "diff" to diff)

    private fun waitFor(what: String, met: () -> Boolean) {
        val end = System.nanoTime() + 20_000_000_000
        while (!met()) {
            assertTrue(System.nanoTime() < end, "waited 20 s for $what")
            Thread.sleep(10)
        }
    }

    private inner class Ide(val project: Project, private val dir: File, private val windows: Windows) {
        val service: RagonProjectService = project.getService(RagonProjectService::class.java)
        val approvals get() = assertNotNull(service.approvals)
        private var told = 0

        /** What the bridge read after the start of the session: the answers. */
        fun sent(): List<Map<String, Any?>> = answers().map { it - "seen" }

        /** The same with what each says its card showed. */
        fun answers(): List<Map<String, Any?>> = File(dir, "sent").readLines().map { Json.asObject(Json.parse(it))!! }.filter { it["method"] == null }

        /** The server says this; back once the plugin has read it. */
        fun server(vararg messages: Map<String, Any?>) {
            val mark = "read-${++told}"
            val after = mapOf("method" to "thread/started", "params" to mapOf("threadId" to mark))
            File(dir, "feed").appendText((messages.toList() + after).joinToString("") { Json.stringify(it) + "\n" })
            waitFor(mark) { service.approvals?.lastThread == mark }
        }

        fun restart() {
            val previous = approvals
            // Do not let the bridge replay queued messages while the new session is still initializing.
            File(dir, "feed").writeText("")
            service.restart()
            waitFor("the new session") { service.approvals?.let { it !== previous } == true }
        }

        val base = project.basePath!!

        /** The server says where the thread works. */
        fun worksIn(folder: Any?) = mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "t1", "cwd" to folder)))

        fun changes(vararg paths: String) = mapOf("method" to "item/started", "params" to ids + ("item" to
            mapOf("type" to "fileChange", "id" to "i1", "status" to "inProgress", "changes" to paths.map(::change))))

        fun asks(vararg more: Pair<String, Any?>) = mapOf("id" to 7, "method" to "item/fileChange/requestApproval", "params" to ids + more)

        /** The windows the card's "Open diff" opens. */
        fun open(item: String = "i1"): List<DiffRequest> = openable(item).also { assertTrue(it.isNotEmpty()) }

        /** The same where there may be nothing to show. */
        fun openable(item: String): List<DiffRequest> {
            windows.opened.clear()
            assertEquals(service.openDiff(approvals, "t1", "u1", item), windows.opened.isNotEmpty())
            return windows.opened.toList()
        }
    }

    /** `folder`: whether the server has said that the thread works in the project, as it does when a thread starts. */
    private fun inTheIde(folder: Boolean = true, test: Ide.() -> Unit) {
        if (SystemInfo.isWindows) throw SkipException("the stand-in bridge is a shell script")
        TestApplicationManager.getInstance()
        val app = ApplicationManager.getApplication()
        val dir = Files.createTempDirectory("ragon-diff").toFile().canonicalFile
        for (file in listOf("a.txt", "b.txt")) File(dir, file).writeText("a\nb\n")
        val bridge = File(dir, "ragon")
        // Answers `initialize`, then passes on what the test writes to `feed` and keeps what the plugin sends in `sent`.
        bridge.writeText(
            """
            #!/bin/sh
            cd "$(dirname "$0")" || exit 1
            echo '{"__ragonIdeFeatures":{"jetbrains_plugin":true}}'
            read -r line
            id=$(printf '%s' "${'$'}line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
            # Reproduce #6525: on restart the replay reaches the service before initialization completes.
            from=+1
            if [ -s feed ]; then
                cat feed
                from=0
            fi
            echo '{"id":"'"${'$'}id"'","result":{"userAgent":"stand-in"}}'
            tail -n "${'$'}from" -f feed &
            trap 'kill $!' EXIT
            cat > sent
            """.trimIndent() + "\n",
        )
        assertTrue(bridge.setExecutable(true))
        File(dir, "feed").createNewFile()
        val windows = Windows()
        val replaced = Disposer.newDisposable()
        app.replaceService(DiffManager::class.java, windows, replaced)
        val settings = RagonSettings.getInstance()
        settings.executable = bridge.path
        val project = ProjectManagerEx.getInstanceEx().openProject(dir.toPath(), OpenProjectTask { isNewProject = true; runConfigurators = false })!!
        try {
            val ide = Ide(project, dir, windows)
            ide.service.ensureStarted()
            waitFor("the session: ${ide.service.state}") { ide.service.approvals != null && File(dir, "sent").exists() }
            if (folder) ide.server(ide.worksIn(ide.base))
            ide.test()
        } finally {
            settings.executable = ""
            app.invokeAndWait { ProjectManagerEx.getInstanceEx().forceCloseProject(project) }
            Disposer.dispose(replaced)
            dir.deleteRecursively()
        }
    }

    /** The request is over. Its number is not given to another. */
    private fun resolved(id: Int) = mapOf("method" to "serverRequest/resolved", "params" to mapOf("requestId" to id))

    private fun toolbar(window: DiffRequest): List<AnAction> = window.getUserData(DiffUserDataKeys.CONTEXT_ACTIONS).orEmpty()
    private fun label(action: AnAction) = action.templatePresentation.text
    private fun labels(window: DiffRequest) = toolbar(window).map(::label)
    private fun action(window: DiffRequest, key: String) = toolbar(window).single { label(it) == Messages.text(key) }

    /** What the toolbar does at each of its updates. */
    private fun enabled(action: AnAction): Boolean = TestActionEvent.createTestEvent(action).let { event ->
        action.update(event)
        event.presentation.isEnabled && event.presentation.isVisible
    }

    private fun press(action: AnAction) = action.actionPerformed(TestActionEvent.createTestEvent(action))

    private val both get() = listOf(Messages.text("accept"), Messages.text("decline"))
    private fun answer(decision: String) = mapOf("id" to 7L, "result" to mapOf("decision" to decision))

    @Test fun acceptInAWindowThatShowsTheWholeRequestSendsOneAnswer() = inTheIde {
        server(changes("a.txt"), asks())
        val window = open().single()
        assertEquals(both, labels(window))
        val accept = action(window, "accept")
        assertTrue(enabled(accept))
        press(accept)
        press(accept)
        press(action(window, "decline"))
        assertFalse(enabled(accept))
        waitFor("the answer") { sent().isNotEmpty() }
        // Whatever the presses after the first sent comes before this one.
        server(changes("a.txt"), asks() + ("id" to 8))
        press(action(open().single(), "decline"))
        waitFor("the last answer") { sent().any { Json.stringify(it["id"]) == "8" } }
        assertEquals(Json.stringify(listOf(answer("accept"), answer("decline") + ("id" to 8L))), Json.stringify(sent()))
        // The bridge passes an approval on only with the request and the files its window showed.
        val seen = mapOf("method" to "item/fileChange/requestApproval", "params" to ids,
            "item" to mapOf("changes" to listOf(mapOf("path" to "a.txt", "kind" to mapOf("type" to "update")))))
        assertEquals(Json.stringify(Json.ordered(seen)), Json.stringify(Json.ordered(answers().first()["seen"])))
    }

    @Test fun aWindowThatDoesNotShowTheWholeRequestHasNoAccept() = inTheIde {
        for ((name, messages) in listOf(
            "two files" to arrayOf(changes("a.txt", "b.txt"), asks() + ("id" to 5)),
            "a reason" to arrayOf(changes("a.txt"), asks("reason" to "to save") + ("id" to 6)),
            "an answer that is not offered" to arrayOf(changes("a.txt"), asks("availableDecisions" to listOf("decline"))),
        )) {
            server(*messages)
            for (window in open()) {
                assertEquals(listOf(Messages.text("decline")), labels(window), name)
                assertTrue(enabled(action(window, "decline")), name)
            }
        }
        assertEquals(emptyList(), sent())
        press(action(open().single(), "decline"))
        waitFor("the answer") { sent().isNotEmpty() }
        assertEquals(Json.stringify(listOf(answer("decline"))), Json.stringify(sent()))
    }

    @Test fun acceptGoesOffInAWindowWhoseRequestChanged() = inTheIde {
        for ((id, case) in listOf<Pair<String, (Int) -> Map<String, Any?>>>(
            "another change list" to { _ -> changes("a.txt", "b.txt") },
            "the same request again" to { id -> asks() + ("id" to id) },
            "a request that cannot be read" to { id -> asks() + ("id" to id) + ("params" to emptyMap<String, Any?>()) },
            "resolved by the server" to { id -> resolved(id) },
        ).withIndex()) {
            val name = case.first
            val news = case.second(id)
            server(changes("a.txt"), asks() + ("id" to id))
            val window = open().single()
            val accept = action(window, "accept")
            assertTrue(enabled(accept), name)
            server(news)
            assertFalse(enabled(accept), name)
            press(accept)
            press(action(window, "decline"))
        }
        server(changes("a.txt"), asks() + ("id" to 8))
        press(action(open().single(), "decline"))
        waitFor("the last answer") { sent().isNotEmpty() }
        assertEquals(Json.stringify(listOf(answer("decline") + ("id" to 8L))), Json.stringify(sent()))
    }

    @Test fun acceptGoesOffInAWindowWhoseFileIsAnotherOneNow() = inTheIde {
        for (folder in listOf("one", "two")) File(project.basePath!!, "$folder/a.txt").apply { parentFile.mkdirs() }.writeText("a\nb\n")
        fun moves(from: String, to: String) = mapOf("method" to "item/started", "params" to ids + ("item" to mapOf("type" to "fileChange", "id" to "i1",
            "status" to "inProgress", "changes" to listOf(change(from) + ("kind" to mapOf("type" to "update", "move_path" to to))))))
        for ((id, name, list) in listOf(Triple(6, "the file", changes("a.txt")), Triple(7, "only the new name", moves("${project.basePath}/one/a.txt", "b.txt")))) {
            server(worksIn("$base/one"), list, asks() + ("id" to id))
            val old = open().single()
            assertTrue(enabled(action(old, "accept")), name)
            server(worksIn("$base/two"))
            assertFalse(enabled(action(old, "accept")), name)
            for (key in listOf("accept", "decline")) press(action(old, key))
        }
        val now = action(open().single(), "accept")
        assertTrue(enabled(now))
        press(now)
        waitFor("the answer") { sent().isNotEmpty() }
        assertEquals(Json.stringify(listOf(answer("accept"))), Json.stringify(sent()))
    }

    /** News that leaves the text of the window as it is and takes away what an approval needs: its windows send nothing. */
    private fun Ide.takesAcceptAway(news: List<Pair<String, Map<String, Any?>>>) {
        for ((n, case) in news.withIndex()) {
            val (name, message) = case
            // An item of its own: one that ended does not begin again.
            fun own(m: Map<String, Any?>): Map<String, Any?> {
                val params = Json.asObject(m["params"])!!
                val item = Json.asObject(params["item"])
                return m + ("params" to params + (if ("itemId" in params) mapOf("itemId" to "i$n") else emptyMap()) +
                    (if (item != null) mapOf("item" to item + ("id" to "i$n")) else emptyMap()))
            }
            server(worksIn(base), own(changes("a.txt")), own(asks() + ("id" to 10 + n)))
            val old = open("i$n").single()
            assertTrue(enabled(action(old, "accept")), name)
            server(own(message))
            assertFalse(enabled(action(old, "accept")), name)
            press(action(old, "accept"))
            assertTrue(openable("i$n").none { Messages.text("accept") in labels(it) }, "$name, a window opened now")
        }
    }

    /** The request 8 can be accepted in a window opened now, and its answer is all that was ever sent. */
    private fun Ide.onlyTheLastIsAccepted() {
        val now = action(open().single(), "accept")
        assertTrue(enabled(now))
        press(now)
        waitFor("the answer") { sent().isNotEmpty() }
        assertEquals(Json.stringify(listOf(answer("accept") + ("id" to 8L))), Json.stringify(sent()))
    }

    @Test fun acceptGoesOffInAWindowWhoseFolderCannotBeRead() = inTheIde {
        fun settings(cwd: Any?) = mapOf("method" to "thread/settings/updated", "params" to mapOf("threadId" to "t1", "threadSettings" to mapOf("cwd" to cwd)))
        takesAcceptAway(listOf(
            "a folder outside the project" to worksIn("/elsewhere"), "a folder that is no text" to worksIn(7),
            "a folder outside the project, settings" to settings("/elsewhere"), "no folder, settings" to settings(null),
            // It may be this thread's.
            "the folder of a thread that is not named" to mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to 7, "cwd" to base))),
        ))
        // A folder that is told only after the question comes too late for it.
        server(worksIn("/elsewhere"), changes("a.txt"), asks(), settings(base))
        assertEquals(listOf(Messages.text("decline")), labels(open().single()))
        // Good again when the folder it was asked in is back.
        server(asks() + ("id" to 8), worksIn("/elsewhere"))
        assertTrue(openable("i1").none { Messages.text("accept") in labels(it) })
        server(settings(base))
        onlyTheLastIsAccepted()
    }

    @Test fun acceptGoesOffInAWindowWhoseItemCannotBeAccepted() = inTheIde {
        fun item(vararg other: Pair<String, Any?>): Map<String, Any?> {
            val started = changes("a.txt")
            val item = Json.asObject(Json.asObject(started["params"])!!["item"])!! + other
            return started + ("params" to ids + ("item" to item))
        }
        takesAcceptAway(listOf(
            "a state that is not known" to item("status" to "applied"), "no state" to item("status" to null),
            "failed" to item("status" to "failed"), "declined" to item("status" to "declined"),
            "another kind" to item("type" to "agentMessage"), "no kind" to item("type" to null),
            "the end of the turn" to mapOf("method" to "turn/completed", "params" to mapOf("threadId" to "t1", "turn" to mapOf("id" to "u1"))),
        ))
        // The same when the state was so before the question. A patch update alone states none.
        val before = listOf("applied", null, "failed", "declined", "completed").withIndex().map { (n, status) -> "state $status" to item("id" to "s$n", "status" to status) } +
            ("only a patch" to mapOf("method" to "item/fileChange/patchUpdated", "params" to ids + mapOf("itemId" to "p", "changes" to listOf(change("a.txt")))))
        for ((n, case) in before.withIndex()) {
            val (name, message) = case
            val params = Json.asObject(message["params"])!!
            val id = (Json.asObject(params["item"])?.get("id") ?: params["itemId"]) as String
            server(message, asks("itemId" to id) + ("id" to 20 + n))
            assertTrue(open(id).none { Messages.text("accept") in labels(it) }, "$name, before the question")
        }
        server(changes("a.txt"), asks() + ("id" to 8))
        onlyTheLastIsAccepted()
    }

    /** The folder has to be known when the request comes: one that is told later is for the requests after it. */
    @Test fun acceptNeedsTheFolderOfTheThread() = inTheIde(folder = false) {
        server(changes("a.txt"), asks())
        for (window in openable("i1")) assertFalse(Messages.text("accept") in labels(window))
        server(worksIn(base))
        assertEquals(listOf(Messages.text("decline")), labels(open().single()))
        server(asks() + ("id" to 8))
        onlyTheLastIsAccepted()
    }

    /** What was not known when the request came is not known to it later, however often it is sent. */
    @Test fun aRequestSentAgainAfterItsChangeWasToldHasNoAccept() = inTheIde {
        server(asks())
        server(changes("a.txt"))
        val first = open().single()
        server(asks())
        val again = open().single()
        for ((name, window) in listOf("opened before it was sent again" to first, "opened after" to again)) {
            assertEquals(listOf(Messages.text("decline")), labels(window), name)
        }
        press(action(first, "decline"))
        // The same question with a number of its own.
        server(asks() + ("id" to 8))
        onlyTheLastIsAccepted()
    }

    @Test fun aWindowOfAnEarlierSessionAnswersNothing() = inTheIde {
        server(changes("a.txt"), asks())
        val old = open().single()
        restart()
        // Give the ready session the same request, by the same number.
        server(worksIn(base), changes("a.txt"), asks())
        for (key in listOf("accept", "decline")) {
            assertFalse(enabled(action(old, key)), key)
            press(action(old, key))
        }
        val now = action(open().single(), "accept")
        assertTrue(enabled(now))
        press(now)
        waitFor("the answer") { sent().isNotEmpty() }
        assertEquals(Json.stringify(listOf(answer("accept"))), Json.stringify(sent()))
    }

    @Test fun aWindowOfAnAppliedChangeHasNoButtons() = inTheIde {
        File(project.basePath!!, "a.txt").writeText("a\nB\n")
        val started = changes("a.txt")
        val item = Json.asObject(Json.asObject(started["params"])!!["item"])!! + ("status" to "completed")
        server(started + mapOf("method" to "item/completed", "params" to ids + ("item" to item)))
        assertEquals(emptyList(), labels(open().single()))
    }

    /** A toolbar draws an action that has no icon as a blank placeholder: each button has one, and says what it does. */
    @Test fun acceptAndDeclineStandInTheToolbarWithTheirWords() = inTheIde {
        server(changes("a.txt"), asks())
        val window = open().single()
        for (key in listOf("accept", "decline")) {
            val button = action(window, key)
            assertNotNull(button.templatePresentation.icon, key)
            val event = TestActionEvent.createTestEvent(button)
            button.update(event)
            assertEquals(true, event.presentation.getClientProperty(ActionUtil.SHOW_TEXT_IN_TOOLBAR), key)
        }
    }

    @Test fun bothButtonsAreOffOnceTheRequestIsAnswered() = inTheIde {
        server(changes("a.txt"), asks())
        val window = open().single()
        press(action(window, "accept"))
        waitFor("the answer") { sent().isNotEmpty() }
        for (key in listOf("accept", "decline")) assertFalse(enabled(action(window, key)), key)
    }

    @Test fun bothButtonsAreOffOnceTheCardHasAnswered() = inTheIde {
        server(changes("a.txt"), asks())
        val window = open().single()
        assertEquals(null, service.answerApproval(approvals, approvals.pendingFileApprovals().single(), "decline"))
        waitFor("the answer") { sent().isNotEmpty() }
        for (key in listOf("accept", "decline")) {
            assertFalse(enabled(action(window, key)), key)
            press(action(window, key))
        }
        // Whatever those presses sent comes before this one.
        server(changes("a.txt"), asks() + ("id" to 8))
        press(action(open().single(), "decline"))
        waitFor("the last answer") { sent().size > 1 }
        assertEquals(Json.stringify(listOf(answer("decline"), answer("decline") + ("id" to 8L))), Json.stringify(sent()))
    }

    private fun <T> onUi(read: () -> T): T {
        var result: Result<T>? = null
        ApplicationManager.getApplication().invokeAndWait { result = runCatching(read) }
        return result!!.getOrThrow()
    }

    private fun parts(of: Container): List<Component> = of.components.flatMap { listOf(it) + if (it is Container) parts(it) else emptyList() }

    /** Tracker #1208, through the panel itself: the press of the switch does not wait for the line that it asks for. */
    @Test fun theLineAboveTheMessageBoxIsReadOffTheUiThread() = inTheIde {
        val panel = onUi { RagonPanel(service) }
        try {
            val switch = parts(panel).filterIsInstance<JCheckBox>().single { it.text == Messages.text("editorContext") }
            val atOnce = onUi {
                switch.doClick()
                val line = parts(panel).filterIsInstance<JLabel>().single { it.text == ContextChip.OFF }
                switch.doClick()
                line to line.text
            }
            assertEquals(ContextChip.OFF, atOnce.second, "the line was read while the UI thread waited")
            waitFor("the line") { onUi { atOnce.first.text } != ContextChip.OFF }
        } finally {
            onUi { panel.dispose() }
        }
    }

    /** The other half of #1208: the line needs the place of a selection, the message its text. */
    @Test fun theLineAboveTheMessageBoxTakesNoSelectedText() = inTheIde {
        onUi {
            val file = assertNotNull(LocalFileSystem.getInstance().refreshAndFindFileByPath("$base/a.txt"))
            val editor = assertNotNull(FileEditorManager.getInstance(project).openTextEditor(OpenFileDescriptor(project, file), true))
            editor.selectionModel.setSelection(0, editor.document.textLength)
            val active = assertNotNull(assertNotNull(service.chipLook()).activeFile)
            assertEquals("", active.activeSelectionContent)
            assertFalse(active.selection.isEmpty)
            assertEquals("a\nb\n", service.editorContext()?.activeFile?.activeSelectionContent)
        }
    }
}
