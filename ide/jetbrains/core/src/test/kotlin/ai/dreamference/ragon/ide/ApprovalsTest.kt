package ai.dreamference.ragon.ide

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class ApprovalsTest {
    private class Disk(val files: MutableMap<String, String> = HashMap(), val links: Set<String> = emptySet()) : FileSystemReader {
        override fun readText(path: String) = files[path]
        override fun realpath(path: String): String? = path
        override fun isSymlink(path: String) = path in links
    }
    private class Host(var ok: Boolean = true) : ApprovalHost {
        val sent = ArrayList<Pair<Any, Any>>()
        val requests = ArrayList<Pair<String, Map<String, Any?>>>()
        val events = ArrayList<ApprovalEvent>()
        override fun sendResponse(id: Any, decision: Any): Boolean { if (ok) sent.add(id to decision); return ok }
        override fun requestServer(method: String, params: Map<String, Any?>) { requests.add(method to params) }
        override fun notify(event: ApprovalEvent) { events.add(event) }
    }
    private class Buffers(val dirty: MutableSet<String> = HashSet()) : BufferState { override fun isDirty(fsPath: String) = fsPath in dirty }

    private val diff = "@@ -1,2 +1,2 @@\n a\n-b\n+B\n"
    private fun change(status: String = "inProgress", path: String = "f.txt", id: String = "i1", turn: String = "t1"): Map<String, Any?> =
        mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to turn, "item" to mapOf(
            "type" to "fileChange", "id" to id, "status" to status,
            "changes" to listOf(mapOf("path" to path, "kind" to mapOf("type" to "update"), "diff" to diff)))))
    private fun request(rid: Any = 7, item: String = "i1", method: String = "item/fileChange/requestApproval"): Map<String, Any?> =
        mapOf("id" to rid, "method" to method, "params" to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to item, "command" to "ls", "cwd" to "/work/p"))
    private fun id(rid: Any = 7, item: String = "i1") = ApprovalIdentity(rid, "th", "t1", item)

    private class Rig(val host: Host = Host(), val buffers: Buffers = Buffers(), val disk: Disk = Disk(mutableMapOf("/work/p/f.txt" to "a\nb\n"))) {
        val c = ApprovalCoordinator(host, buffers, { listOf("/work/p") }, disk)
    }

    @Test fun fileApprovalIsRoutedAndTheFirstAnswerWins() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        assertEquals(listOf("f.txt"), r.c.pendingFileApprovals().single().files)
        val first = r.c.answerFromDiff("th", "i1", "accept")
        assertTrue(first is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(7 to "accept"), r.host.sent)
        val second = r.c.answerFileChange(id(), "decline", ApprovalSource.PANEL)
        assertEquals(AnswerResult.Lost("alreadyResolved"), second)
        assertEquals(1, r.host.sent.size)
        assertTrue(r.host.events.any { it is ApprovalEvent.Resolved && it.source == "diff" })
    }

    @Test fun declineAndCancelNeverNeedACleanBuffer() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.buffers.dirty.add("/work/p/f.txt")
        assertTrue(r.c.answerFileChange(id(), "decline", ApprovalSource.PANEL) is AnswerResult.Won)
    }

    @Test fun acceptIsRefusedOverUnsavedEditsThenWorksAfterSave() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.buffers.dirty.add("/work/p/f.txt")
        val view = r.c.pendingFileApprovals().single()
        assertTrue(view.acceptDisabled); assertEquals("Save or revert f.txt first", view.dirtyMessage)
        for (d in listOf("accept", "acceptForSession")) {
            val lost = r.c.answerFileChange(id(), d, ApprovalSource.DIFF) as AnswerResult.Lost
            assertEquals("dirtyBuffer", lost.reason); assertEquals(listOf("f.txt"), lost.dirtyFiles)
        }
        assertTrue(r.host.sent.isEmpty())
        assertEquals(1, r.c.pendingFileApprovals().size)
        r.buffers.dirty.clear()
        assertTrue(r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) is AnswerResult.Won)
        assertEquals(1, r.host.sent.size)
    }

    @Test fun aMoveTargetCountsForTheDirtyGuard() {
        val r = Rig(); r.disk.files["/work/p/g.txt"] = "x"
        r.c.handleServerMessage(mapOf("method" to "item/started", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
            "type" to "fileChange", "id" to "i1", "changes" to listOf(mapOf("path" to "f.txt", "kind" to mapOf("type" to "update", "move_path" to "g.txt"), "diff" to diff))))))
        r.c.handleServerMessage(request()); r.buffers.dirty.add("/work/p/g.txt")
        assertEquals("dirtyBuffer", (r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
    }

    @Test fun aWrongIdentityOrDecisionWritesNothing() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        assertEquals("identityMismatch", (r.c.answerFileChange(ApprovalIdentity(7, "other", "t1", "i1"), "accept", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
        assertEquals("invalidDecision", (r.c.answerFileChange(id(), "acceptAll", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
        assertEquals("invalidDecision", (r.c.answerFileChange(id(), "{\"acceptWithExecpolicyAmendment\":1}", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty()); assertEquals(1, r.c.pendingFileApprovals().size)
    }

    @Test fun aFailedWriteKeepsTheApprovalPending() {
        val r = Rig(Host(ok = false)); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        assertEquals("sendFailed", (r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
        assertEquals(1, r.c.pendingFileApprovals().size)
        r.host.ok = true
        assertTrue(r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) is AnswerResult.Won)
    }

    @Test fun commandApprovalsAreAnsweredInThePanelOnly() {
        val r = Rig(); r.c.handleServerMessage(request(9, "c1", "item/commandExecution/requestApproval"))
        val p = r.c.pendingCommandApprovals().single()
        assertEquals("ls", p.command); assertEquals("/work/p", p.cwd)
        assertEquals("alreadyResolved", (r.c.answerFileChange(ApprovalIdentity(9, "th", "t1", "c1"), "accept", ApprovalSource.DIFF) as AnswerResult.Lost).reason)
        assertTrue(r.c.answerCommand(ApprovalIdentity(9, "th", "t1", "c1"), "decline") is AnswerResult.Won)
        assertEquals(listOf<Pair<Any, Any>>(9 to "decline"), r.host.sent)
    }

    @Test fun theServerResolvingARequestClosesIt() {
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request())
        r.c.handleServerMessage(mapOf("method" to "serverRequest/resolved", "params" to mapOf("requestId" to 7)))
        assertTrue(r.c.pendingFileApprovals().isEmpty())
        assertEquals("alreadyResolved", (r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
        assertTrue(r.host.sent.isEmpty())
    }

    @Test fun proposedAndBeforeViews() {
        val r = Rig(); r.c.handleServerMessage(change())
        val v = (r.c.diffView("th", "i1") as ApprovalCoordinator.DiffView.Files).files.single()
        assertEquals("a\nb\n", v.left); assertEquals("a\nB\n", v.right)
        r.disk.files["/work/p/f.txt"] = "a\nB\n"; r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        val after = (r.c.diffView("th", "i1") as ApprovalCoordinator.DiffView.Files).files.single()
        assertEquals("a\nb\n", after.left); assertEquals("a\nB\n", after.right)
        r.disk.files["/work/p/f.txt"] = "changed again\n"
        assertTrue(r.c.diffView("th", "i1") is ApprovalCoordinator.DiffView.TextOnly)
    }

    @Test fun anUnappliedEditOnADirtyBufferWarns() {
        val r = Rig(); r.buffers.dirty.add("/work/p/f.txt")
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

    private class Applier(val ok: Boolean = true) : UndoApplier { var got: List<UndoStep>? = null; override fun apply(steps: List<UndoStep>): Boolean { got = steps; return ok } }

    @Test fun undoReverseAppliesAsOneCommandAndSkipsWhatCannotBeUndone() {
        val r = Rig(); r.disk.files["/work/p/f.txt"] = "a\nB\n"; r.disk.files["/work/p/h.txt"] = "zzz\n"; r.disk.files["/work/p/d.txt"] = "a\nB\n"
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        r.c.handleServerMessage(change("completed", "h.txt", "i2").let { it + ("method" to "item/completed") })   // h.txt changed since
        r.c.handleServerMessage(change("completed", "d.txt", "i3").let { it + ("method" to "item/completed") })
        r.buffers.dirty.add("/work/p/d.txt")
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
        val r = Rig(disk = Disk(mutableMapOf("/work/p/f.txt" to "a\nB\n", "/work/p/n.txt" to "x\n"), links = setOf("/work/p/f.txt")))
        r.c.handleServerMessage(change("completed").let { it + ("method" to "item/completed") })
        r.c.handleServerMessage(mapOf("method" to "item/completed", "params" to mapOf("threadId" to "th", "turnId" to "t1", "item" to mapOf(
            "type" to "fileChange", "id" to "i9", "status" to "completed", "changes" to listOf(mapOf("path" to "n.txt", "kind" to mapOf("type" to "add"), "diff" to "@@ -0,0 +1,1 @@\n+x\n"))))))
        val plan = r.c.planUndo("th", "t1")
        assertEquals("path is a symbolic link", plan.skipped.single().reason)
        assertNull(plan.steps.single().before)
    }

    @org.testng.annotations.Test(groups = ["germanMessages"])
    fun germanUndoListsEachSkippedFileAndLeavesTheEditorUntouched() {
        val r = Rig(disk = Disk(links = setOf("/work/p/link.txt")))
        r.buffers.dirty.add("/work/p/dirty.txt")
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
        val r = Rig(); r.c.handleServerMessage(change()); r.c.handleServerMessage(request()); r.c.reset()
        assertEquals("alreadyResolved", (r.c.answerFileChange(id(), "accept", ApprovalSource.PANEL) as AnswerResult.Lost).reason)
    }
}
