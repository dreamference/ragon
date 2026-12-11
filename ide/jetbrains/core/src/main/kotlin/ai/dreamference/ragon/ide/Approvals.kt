package ai.dreamference.ragon.ide

/** The editor's view of unsaved edits; a stand-in in tests, the document manager in the plugin. */
interface BufferState {
    /** True when the file at `fsPath` is open with edits not yet saved. */
    fun isDirty(fsPath: String): Boolean
}

/** What the coordinator needs of its host. */
interface ApprovalHost {
    /** Writes `{ id, result: { decision } }` to the child; false when it could not be written. */
    fun sendResponse(id: Any, decision: Any): Boolean
    /** Sends a request (`review/start`) to the child. */
    fun requestServer(method: String, params: Map<String, Any?>)
    /** Tells the panel; called from whichever thread changed state. */
    fun notify(event: ApprovalEvent) {}
}

/** Applies a turn's undo as ONE editor command, so the editor's own undo reverts it. */
interface UndoApplier {
    fun apply(steps: List<UndoStep>): Boolean
}

sealed interface ApprovalEvent {
    data class Pending(val approval: PendingApproval) : ApprovalEvent
    data class Updated(val approval: PendingApproval) : ApprovalEvent
    data class Resolved(val requestId: Any, val decision: Any?, val source: String) : ApprovalEvent
    data class DirtyWarning(val threadId: String, val itemId: String, val files: List<String>, val message: String) : ApprovalEvent
}

enum class ApprovalKind { FILE_CHANGE, COMMAND }

/** One approval waiting for an answer, as the panel shows it. */
data class PendingApproval(
    val kind: ApprovalKind,
    val requestId: Any,
    val threadId: String,
    val turnId: String,
    val itemId: String,
    val reason: String?,
    val files: List<String> = emptyList(),
    val grantRoot: String? = null,
    val command: String? = null,
    val cwd: String? = null,
    val dirtyFiles: List<String> = emptyList(),
    val acceptDisabled: Boolean = false,
    val dirtyMessage: String? = null,
)

data class ApprovalIdentity(val requestId: Any, val threadId: String, val turnId: String, val itemId: String)

enum class ApprovalSource { PANEL, DIFF }

sealed interface AnswerResult {
    data class Won(val requestId: Any, val decision: Any, val source: ApprovalSource) : AnswerResult
    data class Lost(val reason: String, val dirtyFiles: List<String> = emptyList(), val message: String? = null) : AnswerResult
}

data class UndoStep(
    val displayPath: String,
    val currentPath: String,
    val beforePath: String,
    /** The text to restore; null deletes the file. */
    val before: String?,
    /** The text now; null when the file does not exist. */
    val current: String?,
)

data class UndoSkipped(val path: String, val reason: String)
data class UndoPlan(val steps: List<UndoStep>, val skipped: List<UndoSkipped>)
data class UndoResult(val applied: List<String>, val skipped: List<UndoSkipped>, val note: String?, val editApplied: Boolean)

/** One `fileChange` item the server sent. */
data class FileChangeRecord(
    val id: String,
    val threadId: String,
    val turnId: String,
    val cwd: String?,
    val status: String,
    val changes: List<FileUpdateChange>,
)

object ApprovalText {
    fun refusal(result: AnswerResult.Lost): String =
        result.message ?: Messages.text(
            when (result.reason) {
                "alreadyResolved" -> "approvalAlreadyResolved"
                "identityMismatch" -> "approvalIdentityMismatch"
                "invalidDecision" -> "approvalInvalidDecision"
                "sendFailed" -> "approvalSendFailed"
                "dirtyBuffer" -> "approvalUnsavedEdits"
                else -> "approvalRefused"
            },
        )

    fun saveOrRevertFirst(file: String) = Messages.text("saveOrRevertFirst", "file" to file)
    fun undoSkippedNote(skipped: List<UndoSkipped>) =
        Messages.text("notUndone", "list" to skipped.joinToString("; ") { "${it.path} (${it.reason})" })
    val NO_ACTIVE_THREAD get() = Messages.text("noActiveThread")
    val NO_TURN_TO_UNDO get() = Messages.text("noTurnToUndo")
}

/**
 * Diffs and approvals for one `ragon app-server` (IX4c), the port of VS Code's `approvals.ts` and
 * `diff.ts` (I7). The plugin NEVER writes a file from a diff (D5): the agent applies an accepted
 * change. What this class does: track `fileChange` items, build the proposed and before texts in
 * memory, answer approvals (the first answer wins; Accept is refused while a file it touches has
 * unsaved edits), start a review, and plan and apply an undo through `UndoApplier`.
 */
class ApprovalCoordinator(
    private val host: ApprovalHost,
    private val buffers: BufferState,
    private val roots: () -> List<String>,
    private val fs: FileSystemReader = NioFileSystemReader,
    private val activeThread: () -> String? = { null },
) {
    private val lock = Any()
    private val pendingFiles = LinkedHashMap<String, PendingApproval>()
    private val pendingCommands = LinkedHashMap<String, PendingApproval>()
    private val items = LinkedHashMap<String, FileChangeRecord>()
    private val threadCwd = HashMap<String, String>()
    /** The thread the server spoke of last: the one "Review changes" and "Undo" act on when none is named. */
    @Volatile var lastThread: String? = null
        private set

    private fun currentThread(): String? = activeThread() ?: lastThread

    private fun key(id: Any): String = Json.stringify(id)
    private fun itemKey(thread: String, item: String) = "$thread\u0000$item"

    fun pendingFileApprovals(): List<PendingApproval> = synchronized(lock) { pendingFiles.values.map(::withDirty) }
    fun pendingCommandApprovals(): List<PendingApproval> = synchronized(lock) { pendingCommands.values.toList() }
    fun item(threadId: String, itemId: String): FileChangeRecord? = synchronized(lock) { items[itemKey(threadId, itemId)] }
    fun setThreadCwd(threadId: String, cwd: String) = synchronized(lock) { threadCwd[threadId] = cwd }

    fun resolve(raw: String, threadId: String?): ResolvedFile? =
        WorkspaceFiles.resolve(raw, roots(), synchronized(lock) { threadId?.let { threadCwd[it] } }, fs)

    /** Every path a record's changes touch (and move to) that resolves inside the project. */
    private fun touched(record: FileChangeRecord): List<ResolvedFile> =
        record.changes.flatMap { c ->
            listOfNotNull(resolve(c.path, record.threadId), UnifiedDiff.moveTargetOf(c.kind)?.let { resolve(it, record.threadId) })
        }.distinctBy { it.fsPath }

    private fun dirtyFiles(threadId: String, itemId: String): List<ResolvedFile> {
        val record = items[itemKey(threadId, itemId)] ?: return emptyList()
        return touched(record).filter { buffers.isDirty(it.fsPath) }
    }

    private fun withDirty(p: PendingApproval): PendingApproval {
        val dirty = dirtyFiles(p.threadId, p.itemId)
        return if (dirty.isEmpty()) p.copy(dirtyFiles = emptyList(), acceptDisabled = false, dirtyMessage = null)
        else p.copy(dirtyFiles = dirty.map { it.displayPath }, acceptDisabled = true, dirtyMessage = ApprovalText.saveOrRevertFirst(dirty[0].displayPath))
    }

    // ── what the server sends ─────────────────────────────────────────────────────────────────

    private fun parseChanges(value: Any?): List<FileUpdateChange> =
        (value as? List<*>)?.mapNotNull { e ->
            val o = Json.asObject(e) ?: return@mapNotNull null
            val path = o["path"] as? String ?: return@mapNotNull null
            val diff = o["diff"] as? String ?: ""
            val k = Json.asObject(o["kind"])
            val kind = when (k?.get("type") ?: o["kind"]) {
                "add" -> PatchKind.Add
                "delete" -> PatchKind.Delete
                "update" -> PatchKind.Update((k?.get("movePath") ?: k?.get("move_path")) as? String)
                else -> return@mapNotNull null
            }
            FileUpdateChange(path, kind, diff)
        } ?: emptyList()

    private fun ingestItem(params: Map<String, Any?>) {
        val item = Json.asObject(params["item"]) ?: return
        if (item["type"] != "fileChange") return
        val id = item["id"] as? String ?: return
        val thread = params["threadId"] as? String ?: return
        val turn = params["turnId"] as? String ?: return
        val status = item["status"] as? String ?: "inProgress"
        items[itemKey(thread, id)] = FileChangeRecord(id, thread, turn, threadCwd[thread], status, parseChanges(item["changes"]))
    }

    /** One notification or request from the server (after the filter). */
    fun handleServerMessage(message: Map<String, Any?>) {
        val method = message["method"] as? String ?: return
        val params = Json.asObject(message["params"]) ?: emptyMap()
        val id = message["id"]
        val validId = id is String || id is Number
        val events = ArrayList<ApprovalEvent>()
        (params["threadId"] as? String)?.let { lastThread = it }
        synchronized(lock) {
            if (validId) {
                when (method) {
                    "item/fileChange/requestApproval" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread == null || turn == null || item == null) return
                        val record = items[itemKey(thread, item)]
                        val files = record?.let { r -> r.changes.map { resolve(it.path, thread)?.displayPath ?: it.path } } ?: emptyList()
                        val entry = PendingApproval(ApprovalKind.FILE_CHANGE, id!!, thread, turn, item, params["reason"] as? String, files, params["grantRoot"] as? String)
                        pendingFiles[key(id)] = entry
                        events.add(ApprovalEvent.Pending(withDirty(entry)))
                    }
                    "item/commandExecution/requestApproval" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread == null || turn == null || item == null) return
                        val entry = PendingApproval(
                            ApprovalKind.COMMAND, id!!, thread, turn, item, params["reason"] as? String,
                            command = params["command"] as? String ?: "", cwd = params["cwd"] as? String ?: "",
                        )
                        pendingCommands[key(id)] = entry
                        events.add(ApprovalEvent.Pending(entry))
                    }
                }
            } else {
                when (method) {
                    "thread/started" -> {
                        val t = Json.asObject(params["thread"])
                        val tid = t?.get("id") as? String
                        val cwd = t?.get("cwd") as? String
                        if (tid != null && cwd != null) threadCwd[tid] = cwd
                    }
                    "item/started", "item/completed" -> ingestItem(params)
                    "item/fileChange/patchUpdated" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread != null && turn != null && item != null) {
                            val prev = items[itemKey(thread, item)]
                            items[itemKey(thread, item)] = FileChangeRecord(item, thread, turn, prev?.cwd ?: threadCwd[thread], prev?.status ?: "inProgress", parseChanges(params["changes"]))
                        }
                    }
                    "serverRequest/resolved" -> {
                        val rid = params["requestId"]
                        if (rid != null) {
                            val k = key(rid)
                            val gone = pendingFiles.remove(k) ?: pendingCommands.remove(k)
                            if (gone != null) events.add(ApprovalEvent.Resolved(rid, null, "server"))
                        }
                    }
                }
                if (method == "item/completed" || method == "item/fileChange/patchUpdated") {
                    pendingFiles.values.forEach { events.add(ApprovalEvent.Updated(withDirty(it))) }
                }
                if (method == "item/completed") warnDirtyUnapproved(params, events)
            }
        }
        events.forEach(host::notify)
    }

    /** An edit that landed without a request on a file with unsaved edits: the editor keeps the buffer; the user is warned. */
    private fun warnDirtyUnapproved(params: Map<String, Any?>, events: MutableList<ApprovalEvent>) {
        val item = Json.asObject(params["item"]) ?: return
        if (item["type"] != "fileChange" || item["status"] != "completed") return
        val thread = params["threadId"] as? String ?: return
        val id = item["id"] as? String ?: return
        if (pendingFiles.values.any { it.threadId == thread && it.itemId == id }) return
        val dirty = dirtyFiles(thread, id)
        if (dirty.isNotEmpty()) {
            events.add(ApprovalEvent.DirtyWarning(thread, id, dirty.map { it.displayPath }, Messages.text("dirtyWarning", "files" to dirty.joinToString { it.displayPath })))
        }
    }

    // ── what the user answers ─────────────────────────────────────────────────────────────────

    private val fileDecisions = setOf("accept", "acceptForSession", "decline", "cancel")

    /** Answers a file-change approval from the panel or from the diff view. The first answer wins; Accept is refused over unsaved edits. */
    fun answerFileChange(target: ApprovalIdentity, decision: String, source: ApprovalSource): AnswerResult {
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        val result: AnswerResult
        synchronized(lock) {
            val k = key(target.requestId)
            val entry = pendingFiles[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.threadId != target.threadId || entry.turnId != target.turnId || entry.itemId != target.itemId) {
                return AnswerResult.Lost("identityMismatch")
            }
            if (decision == "accept" || decision == "acceptForSession") {
                val dirty = dirtyFiles(entry.threadId, entry.itemId)
                if (dirty.isNotEmpty()) {
                    val message = ApprovalText.saveOrRevertFirst(dirty[0].displayPath)
                    host.notify(ApprovalEvent.Updated(withDirty(entry)))
                    return AnswerResult.Lost("dirtyBuffer", dirty.map { it.displayPath }, message)
                }
            }
            // Out of the pending set before the write: a second answer finds nothing and loses.
            pendingFiles.remove(k)
            if (!host.sendResponse(entry.requestId, decision)) {
                pendingFiles[k] = entry
                host.notify(ApprovalEvent.Updated(withDirty(entry)))
                return AnswerResult.Lost("sendFailed")
            }
            event = ApprovalEvent.Resolved(entry.requestId, decision, source.name.lowercase())
            result = AnswerResult.Won(entry.requestId, decision, source)
        }
        host.notify(event)
        return result
    }

    /** The pending file approval for an item, for the diff view's Accept and Decline. */
    fun pendingFor(threadId: String, itemId: String): PendingApproval? =
        synchronized(lock) { pendingFiles.values.firstOrNull { it.threadId == threadId && it.itemId == itemId } }

    fun answerFromDiff(threadId: String, itemId: String, decision: String): AnswerResult {
        val p = pendingFor(threadId, itemId) ?: return AnswerResult.Lost("alreadyResolved")
        return answerFileChange(ApprovalIdentity(p.requestId, p.threadId, p.turnId, p.itemId), decision, ApprovalSource.DIFF)
    }

    /** A command approval is answered in the panel only; only the four plain decisions are accepted. */
    fun answerCommand(target: ApprovalIdentity, decision: String): AnswerResult {
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        synchronized(lock) {
            val k = key(target.requestId)
            val entry = pendingCommands[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.threadId != target.threadId || entry.turnId != target.turnId || entry.itemId != target.itemId) {
                return AnswerResult.Lost("identityMismatch")
            }
            pendingCommands.remove(k)
            if (!host.sendResponse(entry.requestId, decision)) {
                pendingCommands[k] = entry
                return AnswerResult.Lost("sendFailed")
            }
            event = ApprovalEvent.Resolved(entry.requestId, decision, "panel")
        }
        host.notify(event)
        return AnswerResult.Won(target.requestId, decision, ApprovalSource.PANEL)
    }

    /** The server restarted: nothing it asked is still waiting. */
    fun reset() {
        val gone = synchronized(lock) {
            val all = pendingFiles.values + pendingCommands.values
            pendingFiles.clear(); pendingCommands.clear(); items.clear()
            all.map { ApprovalEvent.Resolved(it.requestId, null, "reset") }
        }
        gone.forEach(host::notify)
    }

    // ── the texts a diff shows ────────────────────────────────────────────────────────────────

    /** One file of a diff: the left and right text, or why only the diff text can be shown. */
    data class FileView(val displayPath: String, val fsPath: String, val left: String, val right: String)

    sealed interface DiffView {
        data class Files(val files: List<FileView>, val fallback: List<Pair<String, String>>) : DiffView
        data class TextOnly(val files: List<Pair<String, String>>) : DiffView
    }

    /**
     * The proposed change of an item (disk on the left, disk plus diff on the right) while it is
     * pending; once applied, the current file on the right and the diff applied in reverse on the left.
     */
    fun diffView(threadId: String, itemId: String): DiffView? {
        val record = item(threadId, itemId) ?: return null
        val applied = record.status == "completed"
        val views = ArrayList<FileView>()
        val fallback = ArrayList<Pair<String, String>>()
        for (c in record.changes) {
            val file = resolve(c.path, threadId)
            if (file == null) { fallback.add(c.path to c.diff); continue }
            val disk = fs.readText(file.fsPath)
            val out = if (applied) UnifiedDiff.applyReverse(disk, c) else UnifiedDiff.applyForward(disk, c)
            when (out) {
                is PatchOutcome.Failed -> fallback.add(file.displayPath to c.diff)
                is PatchOutcome.Ok -> views.add(
                    if (applied) FileView(file.displayPath, file.fsPath, out.content, disk ?: "")
                    else FileView(file.displayPath, file.fsPath, disk ?: "", out.content),
                )
            }
        }
        return if (views.isEmpty()) DiffView.TextOnly(fallback) else DiffView.Files(views, fallback)
    }

    // ── review and undo ───────────────────────────────────────────────────────────────────────

    /** "Review changes": `review/start` on the working tree's uncommitted changes. Returns false with no thread. */
    fun reviewChanges(threadId: String? = null): Boolean {
        val t = threadId ?: currentThread() ?: return false
        host.requestServer("review/start", linkedMapOf("threadId" to t, "target" to linkedMapOf("type" to "uncommittedChanges")))
        return true
    }

    fun lastCompletedTurnWithChanges(threadId: String): String? = synchronized(lock) {
        items.values.lastOrNull { it.threadId == threadId && it.status == "completed" && it.changes.isNotEmpty() }?.turnId
    }

    /**
     * What undoing a turn would do: its completed items newest first, each file reverse-applied from the
     * text the earlier steps left. A file that changed since, holds unsaved edits, is outside the project
     * or sits behind a symbolic link is skipped with its reason.
     */
    fun planUndo(threadId: String, turnId: String): UndoPlan {
        val records = synchronized(lock) {
            items.values.filter { it.threadId == threadId && it.turnId == turnId && it.status == "completed" }.reversed()
        }
        val steps = ArrayList<UndoStep>()
        val skipped = ArrayList<UndoSkipped>()
        val texts = HashMap<String, String?>()
        fun read(path: String): String? = if (texts.containsKey(path)) texts[path] else fs.readText(path)
        for (r in records) {
            for (c in r.changes.reversed()) {
                val move = UnifiedDiff.moveTargetOf(c.kind)
                val origin = resolve(c.path, threadId)
                val current = if (move != null) resolve(move, threadId) else origin
                if (origin == null || current == null) { skipped.add(UndoSkipped(c.path, Messages.text("undoOutsideProject"))); continue }
                if (buffers.isDirty(current.fsPath) || buffers.isDirty(origin.fsPath)) { skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoUnsavedEdits"))); continue }
                if (WorkspaceFiles.hasSymlinkSegment(current.rootPath, current.fsPath, fs) || WorkspaceFiles.hasSymlinkSegment(origin.rootPath, origin.fsPath, fs)) {
                    skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoSymbolicLink"))); continue
                }
                val now = read(current.fsPath)
                when (val out = UnifiedDiff.applyReverse(now, c)) {
                    is PatchOutcome.Failed -> skipped.add(UndoSkipped(origin.displayPath, out.reason))
                    is PatchOutcome.Ok -> {
                        val before: String? = if (c.kind == PatchKind.Add) null else out.content
                        steps.add(UndoStep(origin.displayPath, current.fsPath, origin.fsPath, before, now))
                        texts[current.fsPath] = before
                        if (move != null) { texts[origin.fsPath] = before; texts[current.fsPath] = null }
                    }
                }
            }
        }
        return UndoPlan(steps, skipped)
    }

    /** "Undo turn's changes": one editor command through `applier`, never `thread/revert`. */
    fun undoTurn(applier: UndoApplier, threadId: String? = null, turnId: String? = null): UndoResult? {
        val t = threadId ?: currentThread() ?: return null
        val turn = turnId ?: lastCompletedTurnWithChanges(t) ?: return null
        val plan = planUndo(t, turn)
        val applied = plan.steps.map { it.displayPath }
        val ok = plan.steps.isNotEmpty() && applier.apply(plan.steps)
        val note = if (plan.skipped.isNotEmpty()) ApprovalText.undoSkippedNote(plan.skipped) else null
        return UndoResult(if (ok) applied else emptyList(), plan.skipped, note, ok)
    }
}
