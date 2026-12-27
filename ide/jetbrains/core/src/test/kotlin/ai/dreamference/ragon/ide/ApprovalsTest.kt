package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue

class ApprovalsTest {
    private class Disk(val files: MutableMap<String, String> = HashMap(), val links: Set<String> = emptySet()) : FileSystemReader {
        var onRead: (() -> Unit)? = null
        override fun readText(path: String): String? { onRead?.invoke(); return files[path] }
        override fun realpath(path: String): String? = path
        override fun isSymlink(path: String) = path in links
    }
    private class Host(var ok: Boolean = true) : ApprovalHost {
        val sent = ArrayList<Pair<Any, Any>>()
        val requests = ArrayList<Pair<String, Map<String, Any?>>>()
        val events = ArrayList<ApprovalEvent>()
        override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean { if (ok) sent.add(id to decision); return ok }
        override fun requestServer(method: String, params: Map<String, Any?>) { requests.add(method to params) }
        override fun notify(event: ApprovalEvent) { events.add(event) }
    }
    private class Buffers(val dirty: MutableSet<String> = HashSet()) : BufferState {
        var onCheck: (() -> Unit)? = null
        override fun isDirty(fsPath: String): Boolean { onCheck?.invoke(); return fsPath in dirty }
    }

    private val diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"
    private fun change(status: String = "inProgress", path: String = "f.txt", id: String = "i1", turn: String = "t1"): Map<String, Any?> =
        mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to turn, "item" to mapOf(
            "type" to "fileChange", "id" to id, "status" to status,
            "changes" to listOf(mapOf("path" to path, "kind" to mapOf("type" to "update"), "diff" to diff)))))
    private fun request(rid: Any = 7, item: String = "i1", method: String = "item/fileChange/requestApproval"): Map<String, Any?> =
        mapOf("id" to rid, "method" to method, "params" to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to item) +
            if (method == "item/commandExecution/requestApproval") mapOf("command" to "ls", "cwd" to whole("/work/p")) else emptyMap())
    private fun patchUpdated(path: String, patch: String = diff) = mapOf(
        "method" to "item/fileChange/patchUpdated",
        "params" to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1",
            "changes" to listOf(mapOf("path" to path, "kind" to mapOf("type" to "update"), "diff" to patch))),
    )

    private fun withApprovalDetails(message: Map<String, Any?>, vararg details: Pair<String, Any?>) =
        message + ("params" to (Json.asObject(message["params"]).orEmpty() + details.toMap()))

    private class Rig(val host: Host = Host(), val buffers: Buffers = Buffers(), val disk: Disk = Disk(mutableMapOf(whole("/work/p/f.txt") to "a\nb\n"))) {
        val c = ApprovalCoordinator(host, buffers, { listOf(whole("/work/p")) }, disk)
        // The server says where a thread works when it starts.
        init { c.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to whole("/work/p"))))) }
        fun card(id: Any = 7) = c.pendingFileApprovals().single { it.requestId == id }
    }

    @Test fun fileApprovalIsRoutedAndTheFirstAnswerWins() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        val card = r.card()
        assertEquals(listOf("f.txt"), card.files)
        val first = r.c.answerFromDiff(r.c.preview("th", "t1", "i1")!!, "accept")
        assertTrue(first is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), r.host.sent)
        val second = r.c.answerFileChange(card, "decline")
        assertEquals(AnswerResult.Lost("alreadyResolved"), second)
        assertEquals(1, r.host.sent.size)
        assertTrue(r.host.events.any { it is ApprovalEvent.Resolved && it.source == "diff" })
    }

    @Test fun declineAndCancelNeverNeedACleanBuffer() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.buffers.dirty.add(whole("/work/p/f.txt"))
        assertTrue(r.c.answerFileChange(r.card(), "decline") is AnswerResult.Won)
    }

    @Test fun acceptIsRefusedOverUnsavedEditsThenWorksAfterSave() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.buffers.dirty.add(whole("/work/p/f.txt"))
        val view = r.c.pendingFileApprovals().single()
        assertFalse(view.acceptDisabled); assertEquals("Save or revert f.txt first", view.dirtyMessage)
        for (d in listOf("accept", "acceptForSession")) {
            val lost = r.c.answerFromDiff(r.c.preview("th", "t1", "i1")!!, d) as AnswerResult.Lost
            assertEquals("dirtyBuffer", lost.reason); assertEquals(listOf("f.txt"), lost.dirtyFiles)
        }
        assertTrue(r.host.sent.isEmpty())
        assertEquals(1, r.c.pendingFileApprovals().size)
        r.buffers.dirty.clear()
        assertTrue(r.c.answerFileChange(r.card(), "accept") is AnswerResult.Won)
        assertEquals(1, r.host.sent.size)
    }

    @Test fun aMoveTargetCountsForTheDirtyGuard() {
        val r = Rig(); r.disk.files[whole("/work/p/g.txt")] = "x"
        r.c.handleServerMessage(mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
            "type" to "fileChange", "id" to "i1", "status" to "inProgress", "changes" to listOf(mapOf("path" to "f.txt", "kind" to mapOf("type" to "update", "move_path" to "g.txt"), "diff" to diff))))))
        r.c.handleServerMessage(request()); r.buffers.dirty.add(whole("/work/p/g.txt"))
        assertEquals(listOf("f.txt", "g.txt"), r.card().files)
        assertEquals("dirtyBuffer", (r.c.answerFileChange(r.card(), "accept") as AnswerResult.Lost).reason)
    }

    @Test fun aWrongIdentityOrDecisionWritesNothing() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        assertEquals("identityMismatch", (r.c.answerFileChange(r.card().copy(threadId = "other"), "accept") as AnswerResult.Lost).reason)
        assertEquals("invalidDecision", (r.c.answerFileChange(r.card(), "acceptAll") as AnswerResult.Lost).reason)
        assertEquals("invalidDecision", (r.c.answerFileChange(r.card(), "{\"acceptWithExecpolicyAmendment\":1}") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty()); assertEquals(1, r.c.pendingFileApprovals().size)
    }

    @Test fun aFailedWriteKeepsTheApprovalPending() {
        val r = Rig(Host(ok = false)); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        assertEquals("sendFailed", (r.c.answerFileChange(r.card(), "accept") as AnswerResult.Lost).reason)
        assertEquals(1, r.c.pendingFileApprovals().size)
        r.host.ok = true
        assertTrue(r.c.answerFileChange(r.card(), "accept") is AnswerResult.Won)
    }

    @Test fun commandApprovalsAreAnsweredInThePanelOnly() {
        val r = Rig(); r.c.handleServerMessage(request(9, "c1", "item/commandExecution/requestApproval"))
        val p = r.c.pendingCommandApprovals().single()
        assertEquals("ls", p.command); assertEquals(whole("/work/p"), p.cwd)
        assertNull(r.c.preview("th", "t1", "c1"))   // no window, and so no answer from one
        assertTrue(r.c.answerCommand(p, "decline") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(9 to "decline"), r.host.sent)
    }

    @Test fun theServerResolvingARequestClosesIt() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        val card = r.card()
        r.c.handleServerMessage(mapOf("method" to "serverRequest/resolved", "params" to mapOf("requestId" to 7)))
        assertTrue(r.c.pendingFileApprovals().isEmpty())
        assertEquals("alreadyResolved", (r.c.answerFileChange(card, "accept") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
    }

    @Test fun panelRefreshesItsFileListWhenThePatchChanges() {
        val r = Rig()
        r.c.handleServerMessage(change())
        r.c.handleServerMessage(request())
        val original = r.card()
        r.c.handleServerMessage(patchUpdated("other.txt"))
        val refreshed = r.card()
        assertEquals(listOf("f.txt"), original.files)
        assertEquals(listOf("other.txt"), refreshed.files)
        assertEquals(listOf("Not shown whole, so it cannot be accepted here: changes", "Ragon wants to change files", "Change: other.txt"), cardLines(refreshed))
        assertEquals(refreshed, r.host.events.filterIsInstance<ApprovalEvent.Updated>().last().approval)
    }

    @Test fun stalePanelButtonsSendNothingEvenWhenOnlyThePatchTextChanged() {
        val r = Rig()
        r.c.handleServerMessage(change())
        r.c.handleServerMessage(request())
        val original = r.card()
        r.c.handleServerMessage(patchUpdated("f.txt", diff.replace("+B", "+C")))
        for (decision in listOf("accept", "acceptForSession", "decline")) {
            assertEquals("staleCard", (r.c.answerFileChange(original, decision) as AnswerResult.Lost).reason)
        }
        // Nor does the new card accept what was not asked; a new question about the new text does.
        assertTrue(r.c.answerFileChange(r.card(), "accept") is AnswerResult.Lost)
        assertTrue(r.host.sent.isEmpty())
        r.c.handleServerMessage(request(8))
        assertTrue(r.c.answerFileChange(r.card(8), "accept") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), r.host.sent)
    }

    @Test fun patchUpdateDuringTheBufferCheckInvalidatesThePanelAnswer() {
        val r = Rig()
        r.c.handleServerMessage(change())
        r.c.handleServerMessage(request())
        val original = r.card()
        r.buffers.onCheck = {
            r.buffers.onCheck = null
            r.c.handleServerMessage(patchUpdated("other.txt"))
        }
        assertEquals("staleCard", (r.c.answerFileChange(original, "accept") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
        assertEquals(listOf("other.txt"), r.card().files)
    }

    @Test fun reusedRequestIdCannotAuthorizeANewCardWithTheSamePatch() {
        val r = Rig()
        r.c.handleServerMessage(change())
        r.c.handleServerMessage(request())
        val original = r.card()
        r.c.handleServerMessage(mapOf("method" to "serverRequest/resolved", "params" to mapOf("requestId" to 7)))
        r.c.handleServerMessage(withApprovalDetails(request(), "grantRoot" to whole("/work/p/generated")))
        assertEquals("staleCard", (r.c.answerFileChange(original, "accept") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
    }

    @Test fun fileCardShowsTheReasonAndWriteGrant() {
        val r = Rig()
        r.c.handleServerMessage(change())
        r.c.handleServerMessage(withApprovalDetails(request(), "reason" to "Regenerate sources", "grantRoot" to whole("/work/p/generated")))
        assertEquals(listOf("Ragon wants to change files", "Change: f.txt", "Reason: Regenerate sources", "Grant write access to: ${whole("/work/p/generated")}"),
            cardLines(r.card()))
    }

    @Test fun networkCardShowsHostAndReasonWithoutAnEmptyCommand() {
        val r = Rig()
        val message = request(9, "c1", "item/commandExecution/requestApproval")
        r.c.handleServerMessage(withApprovalDetails(message,
            "command" to null, "cwd" to null, "reason" to "Fetch dependencies",
            "networkApprovalContext" to mapOf("host" to "packages.example.test:443", "protocol" to "https"),
        ))
        val card = r.c.pendingCommandApprovals().single()
        assertEquals(ApprovalKind.COMMAND, card.kind)
        assertEquals(listOf("Ragon requests network access to packages.example.test:443 (https)", "Reason: Fetch dependencies"),
            cardLines(card))
        assertTrue(r.c.answerCommand(card, "accept") is AnswerResult.Won)
    }

    @Test fun proposedAndBeforeViews() {
        val r = Rig(); r.c.handleServerMessage(change())
        val v = (r.c.diffView("th", "t1", "i1") as ApprovalCoordinator.DiffView.Files).files.single()
        assertEquals("a\nb\n", v.left); assertEquals("a\nB\n", v.right)
        r.disk.files[whole("/work/p/f.txt")] = "a\nB\n"; r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        val after = (r.c.diffView("th", "t1", "i1") as ApprovalCoordinator.DiffView.Files).files.single()
        assertEquals("a\nb\n", after.left); assertEquals("a\nB\n", after.right)
        r.disk.files[whole("/work/p/f.txt")] = "changed again\n"
        assertTrue(r.c.diffView("th", "t1", "i1") is ApprovalCoordinator.DiffView.TextOnly)
    }

    @Test fun anUnappliedEditOnADirtyBufferWarns() {
        val r = Rig(); r.buffers.dirty.add(whole("/work/p/f.txt"))
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        assertNotNull(r.host.events.filterIsInstance<ApprovalEvent.DirtyWarning>().singleOrNull())
    }

    @Test fun reviewStartsOnUncommittedChanges() {
        val r = Rig()
        assertTrue(!r.c.reviewChanges())
        assertTrue(r.c.reviewChanges("th"))
        val (m, p) = r.host.requests.single()
        assertEquals("review/start", m); assertEquals(mapOf("type" to "uncommittedChanges"), p["target"])
    }

    private class Applier(val ok: Boolean = true, val refuse: Set<String> = emptySet()) : UndoApplier {
        var got: List<UndoStep>? = null
        override fun apply(steps: List<UndoStep>): List<UndoOutcome> { got = steps; return steps.map { UndoOutcome(it.displayPath, ok && it.displayPath !in refuse, if (ok && it.displayPath !in refuse) null else "refused") } }
    }

    @Test fun stableAncestorAliasSupportsPreviewAndUndo() {
        if (System.getProperty("os.name").startsWith("Windows")) throw org.testng.SkipException("Requires a directory symlink")
        val temp = java.nio.file.Files.createTempDirectory("ragon-aliased-project").toRealPath()
        try {
            val parent = java.nio.file.Files.createDirectory(temp.resolve("parent"))
            val project = java.nio.file.Files.createDirectory(parent.resolve("project"))
            val file = java.nio.file.Files.writeString(project.resolve("f.txt"), "a\nB\n")
            val root = java.nio.file.Files.createSymbolicLink(temp.resolve("alias"), parent).resolve("project").toString()
            val coordinator = ApprovalCoordinator(Host(), Buffers(), { listOf(root) }, NioFileSystemReader)
            coordinator.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to root))))
            coordinator.handleServerMessage(change("completed") + ("method" to "item/completed"))
            val view = coordinator.diffView("th", "t1", "i1")
            if (view !is ApprovalCoordinator.DiffView.Files) throw AssertionError("bug #5633: expected a native diff")
            assertEquals("a\nb\n", view.files.single().left)
            assertEquals("a\nB\n", view.files.single().right)

            val applier = Applier()
            val result = assertNotNull(coordinator.undoTurn(applier, "th"))
            assertTrue(result.editApplied)
            assertEquals(listOf("f.txt"), result.applied)
            val step = applier.got!!.single()
            assertEquals(file.fileName.toString(), step.displayPath)
            assertEquals(java.nio.file.Paths.get(root).resolve("f.txt").toString(), step.currentPath)
            assertEquals("a\nb\n", step.before)
        } finally {
            java.nio.file.Files.walk(temp).use { paths ->
                paths.sorted(Comparator.reverseOrder()).forEach { java.nio.file.Files.delete(it) }
            }
        }
    }

    @Test fun undoDoesNotRepeatATurnThatAlreadyChangedFiles() {
        val r = Rig()
        r.disk.files["/work/p/f.txt"] = "x\n"
        r.disk.files["/work/p/older.txt"] = "a\nB\n"
        r.c.handleServerMessage(change("completed", "older.txt", "i0", "t0") + ("method" to "item/completed"))
        r.c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf(
            "threadId" to "th", "turnId" to "t1", "item" to mapOf(
                "type" to "fileChange", "id" to "i1", "status" to "completed", "changes" to listOf(
                    mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to "@@ -1,2 +1 @@\n x\n-y\n"),
                ),
            ),
        )))
        val applier = object : UndoApplier {
            override fun apply(steps: List<UndoStep>): List<UndoOutcome> = steps.map {
                r.disk.files[it.beforePath] = requireNotNull(it.before)
                UndoOutcome(it.displayPath, true)
            }
        }

        assertEquals(listOf("f.txt"), r.c.undoTurn(applier, "th")?.applied)
        assertEquals("x\ny\n", r.disk.files["/work/p/f.txt"])
        val repeated = r.c.undoTurn(applier, "th", "t1")
        assertNull(repeated)
        assertEquals("x\ny\n", r.disk.files["/work/p/f.txt"])
        assertEquals(listOf("older.txt"), r.c.undoTurn(applier, "th")?.applied)
        assertNull(r.c.undoTurn(applier, "th"))
    }

    @Test fun undoWaitsForTheRunningTurnToComplete() {
        val r = Rig()
        r.disk.files["/work/p/f.txt"] = "a\nB\n"
        val turn = mapOf("threadId" to "th", "turn" to mapOf("id" to "t1"))
        r.c.handleServerMessage(mapOf("method" to "turn/started", "params" to turn))
        r.c.handleServerMessage(change("completed") + ("method" to "item/completed"))
        val applier = Applier()

        val running = r.c.undoTurn(applier, "th")
        assertNull(running)
        assertNull(applier.got)
        r.c.handleServerMessage(mapOf("method" to "turn/completed", "params" to turn))
        assertEquals(listOf("f.txt"), r.c.undoTurn(Applier(), "th")?.applied)
    }

    @Test fun undoReverseAppliesAsOneCommandAndSkipsWhatCannotBeUndone() {
        val r = Rig(); r.disk.files[whole("/work/p/f.txt")] = "a\nB\n"; r.disk.files[whole("/work/p/h.txt")] = "zzz\n"; r.disk.files[whole("/work/p/d.txt")] = "a\nB\n"
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        r.c.handleServerMessage(change("completed", "h.txt", "i2").let { it + ("method" to "item/completed") })   // h.txt changed since
        r.c.handleServerMessage(change("completed", "d.txt", "i3").let { it + ("method" to "item/completed") })
        r.buffers.dirty.add(whole("/work/p/d.txt"))
        val a = Applier()
        val res = r.c.undoTurn(a, "th")!!
        assertEquals(listOf("f.txt"), res.applied); assertTrue(res.editApplied)
        assertEquals("a\nb\n", a.got!!.single().before)
        assertEquals(setOf("h.txt" to true, "d.txt" to true), res.skipped.map { it.path to true }.toSet())
        assertTrue(res.skipped.single { it.path == "d.txt" }.reason.contains("unsaved"))
        assertNotNull(res.note)
        assertTrue(r.host.requests.isEmpty()) // never thread/revert
    }

    @Test fun undoSkipsASymlinkAndAnAddedFileIsDeleted() {
        val r = Rig(disk = Disk(mutableMapOf(whole("/work/p/f.txt") to "a\nB\n", whole("/work/p/n.txt") to "x\n"), links = setOf(whole("/work/p/f.txt"))))
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        r.c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
            "type" to "fileChange", "id" to "i9", "status" to "completed", "changes" to listOf(mapOf("path" to "n.txt", "kind" to mapOf("type" to "add"), "diff" to "@@ -0,0 +1,1 @@\n+x\n"))))))
        val plan = r.c.planUndo("th", "t1")
        assertEquals("path is a symbolic link", plan.skipped.single().reason)
        assertNull(plan.steps.single().before)
    }

    @org.testng.annotations.Test(groups = ["germanMessages"])
    fun germanUndoListsEachSkippedFileAndLeavesTheEditorUntouched() {
        val r = Rig(disk = Disk(links = setOf(whole("/work/p/link.txt"))))
        r.buffers.dirty.add(whole("/work/p/dirty.txt"))
        for (path in listOf("../outside.txt", "dirty.txt", "link.txt", "missing.txt")) {
            r.c.handleServerMessage(change("completed", path, path) + ("method" to "item/completed"))
        }
        val applier = Applier()
        val result = r.c.undoTurn(applier, "th")!!
        val expected = listOf(
            "missing.txt" to "aktualisierte Datei fehlt auf dem Datenträger",
            "link.txt" to "der Pfad ist ein symbolischer Link",
            "dirty.txt" to "enthält ungespeicherte Änderungen",
            "../outside.txt" to "außerhalb des Projekts",
        )
        assertEquals(expected, result.skipped.map { it.path to it.reason })
        assertEquals("Nicht rückgängig gemacht: " + expected.joinToString("; ") { (file, why) -> "$file ($why)" }, result.note)
        assertTrue(result.applied.isEmpty())
        assertNull(applier.got)
        val warning = r.host.events.filterIsInstance<ApprovalEvent.DirtyWarning>().single()
        assertEquals(Messages.table("de").getValue("dirtyWarning").replace("{files}", "dirty.txt"), warning.message)
    }

    @org.testng.annotations.Test(groups = ["germanMessages"])
    fun germanRefusalsDisplayTheCauseWithoutLeakingAnUnknownCode() {
        val expected = mapOf(
            "alreadyResolved" to "approvalAlreadyResolved",
            "identityMismatch" to "approvalIdentityMismatch",
            "invalidDecision" to "approvalInvalidDecision",
            "sendFailed" to "approvalSendFailed",
            "dirtyBuffer" to "approvalUnsavedEdits",
            "diffNotWhole" to "diffNotWhole",
            "<unknown>" to "approvalRefused",
        )
        for ((reason, key) in expected) {
            assertEquals(Messages.table("de").getValue(key), ApprovalText.refusal(AnswerResult.Lost(reason)))
        }
        assertEquals("Detail", ApprovalText.refusal(AnswerResult.Lost("dirtyBuffer", message = "Detail")))
    }

    @Test fun undoWithNoThreadOrTurnDoesNothing() {
        val r = Rig(); assertNull(r.c.undoTurn(Applier())); assertNull(r.c.undoTurn(Applier(), "th"))
    }

    @Test fun anAnswerToAnApprovalAfterAResetLoses() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        val card = r.card()
        r.c.reset()
        assertEquals("alreadyResolved", (r.c.answerFileChange(card, "accept") as AnswerResult.Lost).reason)
    }

    // ── w2-fx140: the cross-family findings of PR #140 ───────────────────────────────────────

    @Test fun overflowingThePendingQueueRefusesDelivery() {
        val r = Rig()
        r.c.handleServerMessage(change())
        for (i in 0..256) r.c.handleServerMessage(request(i, "i$i"))
        assertEquals(256, r.c.pendingFileApprovals().size)
        assertTrue(r.c.pendingFileApprovals().all { it.acceptDisabled })
        assertTrue(r.c.answerFileChange(r.card(1), "accept") is AnswerResult.Lost)
        assertTrue(r.host.sent.isEmpty())
    }

    @Test fun oversizedApprovalFrameNeverDeliversItsSuffix() {
        val messages = mutableListOf<String>()
        val input = ("x".repeat(8193) + "\n{}\n").byteInputStream()
        assertFalse(readFrames(input, 8192, messages::add))
        assertTrue(messages.isEmpty())
    }

    @Test fun oversizedFileCannotSupplyTextForUndo() {
        val path = java.nio.file.Files.createTempFile("undo-size", ".txt")
        try {
            java.nio.file.Files.writeString(path, "within the limit")
            assertEquals("within the limit", NioFileSystemReader.readText(path.toRealPath().toString()))
            java.nio.file.Files.write(path, ByteArray(NioFileSystemReader.MAX_FILE_BYTES + 1))
            kotlin.test.assertFailsWith<java.io.IOException> { NioFileSystemReader.readText(path.toString()) }
        } finally { java.nio.file.Files.delete(path) }
    }

    @Test fun malformedEntryInvalidatesTheEntireBatch() {
        val r = Rig()
        r.c.handleServerMessage(request())
        val valid = mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to diff)
        for (invalid in listOf(null, mapOf("path" to "x", "kind" to mapOf("type" to "update")), valid + ("kind" to mapOf("type" to "update", "movePath" to 9)))) {
            r.c.handleServerMessage(mapOf("method" to "item/fileChange/patchUpdated", "params" to
                mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1", "changes" to listOf(valid, invalid))))
            assertTrue(r.c.pendingFileApprovals().single().acceptDisabled)
            assertTrue(r.c.answerFileChange(r.card(), "accept") is AnswerResult.Lost)
            assertTrue(r.host.sent.isEmpty())
        }
    }

    @Test fun updateWhileBuildingPreviewCannotAuthorizeTheNewPatch() {
        val r = Rig()
        r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.disk.onRead = {
            r.disk.onRead = null
            r.c.handleServerMessage(change(path = "new.txt"))
        }
        val preview = r.c.preview("th", "t1", "i1")!!
        assertEquals("f.txt", (preview.view as ApprovalCoordinator.DiffView.Files).files.single().displayPath)
        assertTrue(r.c.answerFromDiff(preview, "accept") is AnswerResult.Lost)
        assertTrue(r.host.sent.isEmpty())
    }

    @Test fun updateWhileCheckingBuffersCannotConsumeTheChangedRequest() {
        val r = Rig()
        r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        val preview = r.c.preview("th", "t1", "i1")!!
        r.buffers.onCheck = {
            r.buffers.onCheck = null
            r.c.handleServerMessage(change(path = "new.txt"))
        }
        assertTrue(r.c.answerFromDiff(preview, "accept") is AnswerResult.Lost)
        assertTrue(r.host.sent.isEmpty())
        assertEquals(1, r.c.pendingFileApprovals().size)
    }

    @Test fun unavailableDocumentRollsBackCreationAndNeverMovesTheFile() {
        var created = false
        var moved = false
        val outcome = restoreUndoText("file", "before", { created = true; null }, { moved = true }, { created = false })
        assertFalse(outcome.done); assertFalse(outcome.partial); assertFalse(created); assertFalse(moved)
    }

    @Test fun writeFailureRollsBackAMoveAndReportsAnyPartialFailure() {
        var moved = false
        fun restore(failRollback: Boolean) = restoreUndoText("file", "before", { { _ -> error("write failed") } },
            { moved = true }, { if (failRollback) error("rollback failed"); moved = false })
        assertFalse(restore(false).done); assertFalse(moved)
        assertTrue(restore(true).partial); assertTrue(moved)
    }

    @Test fun anApprovalBeforeItsChangeDetailsCannotBeAccepted() {
        val r = Rig(); r.c.handleServerMessage(request())
        val view = r.c.pendingFileApprovals().single()
        assertTrue(view.acceptDisabled); assertEquals(Messages.text("declineOnly"), view.dirtyMessage)
        for (d in listOf("accept", "acceptForSession")) assertEquals("noChangeDetails", (r.c.answerFileChange(r.card(), d) as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
        assertTrue(r.c.answerFileChange(r.card(), "decline") is AnswerResult.Won)   // refusing never needs details
    }

    @Test fun detailsThatArriveLaterDoNotEnableAccept() {
        // The server tells the item before it asks, so what comes later is not what was asked.
        val r = Rig(); r.c.handleServerMessage(request())
        r.c.handleServerMessage(change())
        assertTrue(r.c.pendingFileApprovals().single().acceptDisabled)
        val before = Rig(); before.c.handleServerMessage(change()); before.c.handleServerMessage(request())
        assertTrue(!before.c.pendingFileApprovals().single().acceptDisabled)
        // an empty list, another turn's record, and a path outside the project are not checkable
        val e = Rig(); e.c.handleServerMessage(request())
        e.c.handleServerMessage(mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf("type" to "fileChange", "id" to "i1", "changes" to emptyList<Any>()))))
        assertTrue(e.c.pendingFileApprovals().single().acceptDisabled)
        val o = Rig(); o.c.handleServerMessage(request()); o.c.handleServerMessage(change(turn = "t2"))
        assertTrue(o.c.pendingFileApprovals().single().acceptDisabled)
        val x = Rig(); x.c.handleServerMessage(request()); x.c.handleServerMessage(change(path = whole("/outside/example.txt")))
        assertTrue(x.c.pendingFileApprovals().single().acceptDisabled)
        assertEquals("noChangeDetails", (x.c.answerFileChange(x.card(), "accept") as AnswerResult.Lost).reason)
        assertTrue(x.host.sent.isEmpty())
        assertNull(x.c.preview("th", "t1", "i1"))
    }

    @Test fun aDiffToolbarIsBoundToItsRequestAndRevision() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        val before = r.c.preview("th", "t1", "i1")!!
        val rev = r.card().revision!!
        // the patch changes after the view opened: the old toolbar loses and sends nothing
        r.c.handleServerMessage(mapOf("method" to "item/fileChange/patchUpdated", "params" to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1",
            "changes" to listOf(mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+C\n")))))
        assertEquals("staleDiff", (r.c.answerFromDiff(before, "accept") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
        // an identical re-send does not move the revision
        assertTrue(r.card().revision!! > rev)
        val after = r.c.preview("th", "t1", "i1")!!
        // a request resolved and replaced by a later one with another id: the old toolbar cannot answer the new one
        r.c.handleServerMessage(mapOf("method" to "serverRequest/resolved", "params" to mapOf("requestId" to 7)))
        r.c.handleServerMessage(request(8))
        assertEquals("alreadyResolved", (r.c.answerFromDiff(after, "accept") as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
        assertTrue(r.c.answerFromDiff(r.c.preview("th", "t1", "i1")!!, "accept") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(8 to "accept"), r.host.sent)
    }

    @Test fun anUnchangedPatchKeepsTheRevision() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request()); val rev = assertNotNull(r.card().revision)
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        assertEquals(rev, r.card().revision)
    }

    @Test fun aCompletedItemStaysReviewableAndRawPatchesSurface() {
        val r = Rig(); r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        assertTrue(r.host.events.any { it is ApprovalEvent.ItemsChanged })
        assertEquals(listOf("i1"), r.c.reviewableItems("th").map { it.id })
        // the file changed since: only the raw patch can be shown, and it is offered
        r.disk.files[whole("/work/p/f.txt")] = "changed again\n"
        val v = r.c.diffView("th", "t1", "i1")!!
        assertEquals(listOf("f.txt" to diff), r.c.rawPatches(v))
        // a mixed item: one file rebuilt, one not
        val m = Rig(); m.disk.files[whole("/work/p/g.txt")] = "zzz\n"
        m.c.handleServerMessage(mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf("type" to "fileChange", "id" to "i1", "changes" to listOf(
            mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to diff), mapOf("path" to "g.txt", "kind" to mapOf("type" to "update"), "diff" to diff))))))
        val mv = m.c.diffView("th", "t1", "i1") as ApprovalCoordinator.DiffView.Files
        assertEquals(1, mv.files.size); assertEquals(listOf("g.txt" to diff), m.c.rawPatches(mv))
    }

    private fun moveItem(r: Rig) = r.c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
        "type" to "fileChange", "id" to "m1", "status" to "completed", "changes" to listOf(mapOf("path" to "f.txt", "kind" to mapOf("type" to "update", "move_path" to "g.txt"), "diff" to diff))))))

    @Test fun undoOfAMoveSkipsAnOccupiedOriginalBeforeWriting() {
        val r = Rig(); r.disk.files.remove(whole("/work/p/f.txt")); r.disk.files[whole("/work/p/g.txt")] = "a\nB\n"
        moveItem(r)
        val free = r.c.planUndo("th", "t1")
        assertEquals(1, free.steps.size); assertEquals(whole("/work/p/f.txt"), free.steps[0].beforePath)
        r.disk.files[whole("/work/p/f.txt")] = "someone else's file\n"   // the original name is occupied now
        val plan = r.c.planUndo("th", "t1")
        assertTrue(plan.steps.isEmpty())
        assertEquals("the original name is taken", plan.skipped.single().reason)
        val a = Applier()
        val res = r.c.undoTurn(a, "th")!!
        assertTrue(a.got == null); assertTrue(!res.editApplied); assertTrue(res.applied.isEmpty())
    }

    @Test fun undoReportsWhatTheApplierActuallyDid() {
        val r = Rig(); r.disk.files[whole("/work/p/f.txt")] = "a\nB\n"; r.disk.files[whole("/work/p/d.txt")] = "a\nB\n"
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        r.c.handleServerMessage(change("completed", "d.txt", "i3").let { it + ("method" to "item/completed") })
        val none = r.c.undoTurn(Applier(ok = false), "th")!!
        assertTrue(none.applied.isEmpty()); assertTrue(!none.editApplied); assertEquals(2, none.skipped.size)
        val res = r.c.undoTurn(Applier(refuse = setOf("d.txt")), "th")!!
        assertEquals(listOf("f.txt"), res.applied); assertTrue(res.editApplied)
        assertEquals("refused", res.skipped.single { it.path == "d.txt" }.reason)
    }

    @Test fun diffOfACompletedMoveReadsTheNewPath() {
        for ((patch, after) in listOf(diff to "a\nB\n", "" to "a\nb\n")) {
            val r = Rig(); r.disk.files.remove("/work/p/f.txt"); r.disk.files["/work/p/g.txt"] = after
            r.c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
                "type" to "fileChange", "id" to "m1", "status" to "completed", "changes" to listOf(mapOf("path" to "f.txt", "kind" to mapOf("type" to "update", "move_path" to "g.txt"), "diff" to patch))))))
            val view = assertIs<ApprovalCoordinator.DiffView.Files>(r.c.diffView("th", "t1", "m1"))
            val file = view.files.single()
            assertEquals("a\nb\n", file.left)
            assertEquals(after, file.right)
            assertEquals("/work/p/g.txt", file.fsPath)
        }
    }

    /** A disk that ignores case, as macOS and Windows do by default: either name finds the file, and its real path has the stored one. */
    private class CaseBlindDisk(private val files: Map<String, String>) : FileSystemReader {
        private fun stored(path: String) = files.keys.firstOrNull { it.equals(path, ignoreCase = true) }
        override fun readText(path: String): String? = stored(path)?.let(files::get)
        override fun realpath(path: String): String = stored(path) ?: path
        override fun isSymlink(path: String) = false
    }

    @Test fun undoOfACaseOnlyRenameIsNotRefused() {
        val c = ApprovalCoordinator(Host(), Buffers(), { listOf("/work/p") }, CaseBlindDisk(mapOf("/work/p/README.md" to "a\nB\n")))
        c.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to "/work/p"))))
        c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
            "type" to "fileChange", "id" to "m1", "status" to "completed", "changes" to listOf(mapOf("path" to "readme.md", "kind" to mapOf("type" to "update", "move_path" to "README.md"), "diff" to diff))))))
        val plan = c.planUndo("th", "t1")
        assertEquals(emptyList<UndoSkipped>(), plan.skipped)
        val step = plan.steps.single()
        assertEquals("/work/p/README.md", step.currentPath)
        assertEquals("/work/p/readme.md", step.beforePath)
        assertEquals("a\nb\n", step.before)
    }
}
