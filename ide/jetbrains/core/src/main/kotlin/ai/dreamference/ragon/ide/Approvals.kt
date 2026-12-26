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
    /** One outcome per step, in order: a step that was not written carries the reason. */
    fun apply(steps: List<UndoStep>): List<UndoOutcome>
}

data class UndoOutcome(val displayPath: String, val done: Boolean, val reason: String? = null, val partial: Boolean = false)

/** Prepare a writable editor document before moving a file; reverse any creation or move if restoration fails. */
fun restoreUndoText(path: String, text: String, document: () -> ((String) -> Unit)?,
                    relocate: () -> Unit, rollback: () -> Unit): UndoOutcome {
    return try {
        val write = document() ?: error(Messages.text("undoNotWritable"))
        relocate()
        write(text)
        UndoOutcome(path, true)
    } catch (failure: Exception) {
        try {
            rollback()
            UndoOutcome(path, false, failure.message ?: Messages.text("undoNotRestored"))
        } catch (_: Exception) {
            UndoOutcome(path, false, Messages.text("undoPartial"), partial = true)
        }
    }
}

sealed interface ApprovalEvent {
    data class Pending(val approval: PendingApproval) : ApprovalEvent
    data class Updated(val approval: PendingApproval) : ApprovalEvent
    data class Resolved(val requestId: Any, val decision: Any?, val source: String) : ApprovalEvent
    /** A file-change item was completed or its patch changed: the panel's list of reviewable edits is stale. */
    data class ItemsChanged(val threadId: String) : ApprovalEvent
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
    val networkHost: String? = null,
    val networkProtocol: String? = null,
    val revision: Int? = null,
    internal val requestToken: Any = Any(),
    val dirtyFiles: List<String> = emptyList(),
    /** Accept waits for the change details. Unsaved edits do not set it: they are checked when Accept is pressed. */
    val acceptDisabled: Boolean = false,
    val dirtyMessage: String? = null,
    /** What else the request asks for, and what of it the card cannot show whole. */
    val scope: ApprovalScope = ApprovalScope(),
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
    /** Bumped whenever the change list differs from the one before: a diff toolbar is bound to the revision it showed. */
    val revision: Int = 1,
)

object ApprovalText {
    /** Why an answer was not sent, in words: the reason codes are never shown. */
    fun refusal(result: AnswerResult.Lost): String =
        result.message ?: Messages.text(
            when (result.reason) {
                "alreadyResolved" -> "approvalAlreadyResolved"
                "identityMismatch" -> "approvalIdentityMismatch"
                "invalidDecision" -> "approvalInvalidDecision"
                "sendFailed" -> "approvalSendFailed"
                "dirtyBuffer" -> "approvalUnsavedEdits"
                "staleDiff" -> "staleDiff"
                "sessionLimit" -> "sessionLimit"
                "unshown" -> "approvalUnshown"
                else -> "approvalRefused"
            },
        )

    fun saveOrRevertFirst(file: String) = Messages.text("saveOrRevertFirst", "file" to file)
    fun undoSkippedNote(skipped: List<UndoSkipped>) =
        Messages.text("notUndone", "list" to skipped.joinToString("; ") { "${it.path} (${it.reason})" })
    val NO_ACTIVE_THREAD get() = Messages.text("noActiveThread")
    val NO_TURN_TO_UNDO get() = Messages.text("noTurnToUndo")
    val WAITING_FOR_DETAILS get() = Messages.text("waitingForDetails")
    fun cardLines(approval: PendingApproval): List<String> = buildList {
        val command = approval.command?.let(ApprovalScope::plainText)
        val host = approval.networkHost?.let(ApprovalScope::plainLine)
        // First, so a long file list never hides what blocks Accept.
        approval.dirtyMessage?.let { add(it) }
        if (approval.scope.unshown.isNotEmpty()) {
            add(Messages.text("cardNotWhole", "fields" to approval.scope.unshown.joinToString()))
        }
        when {
            approval.kind == ApprovalKind.FILE_CHANGE ->
                add(
                    if (approval.files.isEmpty()) Messages.text("wantsChangeFiles")
                    else Messages.text("wantsChange", "files" to approval.files.joinToString()),
                )
            host != null -> {
                val protocol = approval.networkProtocol?.let { " ($it)" }.orEmpty()
                add(Messages.text("wantsNetwork", "host" to "$host$protocol"))
                command?.let { add(Messages.text("cardCommand", "command" to it)) }
            }
            command != null -> add(Messages.text("wantsRun", "command" to command))
            else -> add(Messages.text("wantsCommand"))
        }
        approval.cwd?.let { add(Messages.text("cardFolder", "cwd" to ApprovalScope.plainLine(it))) }
        approval.reason?.let { add(Messages.text("cardReason", "reason" to ApprovalScope.plainLine(it))) }
        approval.grantRoot?.let { add(Messages.text("cardGrant", "root" to ApprovalScope.plainLine(it))) }
        addAll(approval.scope.lines)
    }

    val MORE_DETAILS get() = Messages.text("moreDetails")
    val STALE_CARD get() = Messages.text("staleCard")
    val STALE_DIFF get() = Messages.text("staleDiff")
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
    private var overloaded = false
    private var storedChars = 0L
    private fun weight(changes: List<FileUpdateChange>): Long =
        changes.sumOf { it.path.length.toLong() + it.diff.length + (UnifiedDiff.moveTargetOf(it.kind)?.length ?: 0) }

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

    fun pendingFileApprovals(): List<PendingApproval> = synchronized(lock) { pendingFiles.values.map(::fileCard) }
    fun pendingCommandApprovals(): List<PendingApproval> = synchronized(lock) { pendingCommands.values.toList() }
    fun item(threadId: String, itemId: String): FileChangeRecord? = synchronized(lock) { items[itemKey(threadId, itemId)] }
    fun setThreadCwd(threadId: String, cwd: String) = synchronized(lock) {
        if (threadId !in threadCwd && threadCwd.size >= 1024) overloaded = true
        else if (!overloaded) threadCwd[threadId] = cwd
    }

    fun resolve(raw: String, threadId: String?): ResolvedFile? =
        WorkspaceFiles.resolve(raw, roots(), synchronized(lock) { threadId?.let { threadCwd[it] } }, fs)

    private fun changePaths(record: FileChangeRecord): List<String> = record.changes.flatMap { change ->
        listOfNotNull(change.path, UnifiedDiff.moveTargetOf(change.kind))
    }.distinct()

    /** Every path a record's changes touch (and move to) that resolves inside the project. */
    private fun touched(record: FileChangeRecord): List<ResolvedFile> =
        changePaths(record).mapNotNull { resolve(it, record.threadId) }.distinctBy { it.fsPath }

    private fun dirtyFiles(threadId: String, itemId: String): List<ResolvedFile> {
        val record = items[itemKey(threadId, itemId)] ?: return emptyList()
        return touched(record).filter { buffers.isDirty(it.fsPath) }
    }

    private fun recordFor(approval: PendingApproval): FileChangeRecord? =
        items[itemKey(approval.threadId, approval.itemId)]?.takeIf { it.turnId == approval.turnId }

    private fun fileCard(approval: PendingApproval): PendingApproval {
        val record = recordFor(approval)
        val paths = record?.let(::changePaths).orEmpty().associateWith { resolve(it, approval.threadId) }
        val files = paths.map { (raw, file) -> file?.displayPath ?: raw }.distinct()
        val checkable = !overloaded && paths.isNotEmpty() && paths.values.none { it == null }
        val dirty = if (checkable) paths.values.filterNotNull().distinctBy { it.fsPath }.filter { buffers.isDirty(it.fsPath) }
            else emptyList()
        val message = when {
            !checkable -> ApprovalText.WAITING_FOR_DETAILS
            dirty.isNotEmpty() -> ApprovalText.saveOrRevertFirst(dirty.first().displayPath)
            else -> null
        }
        return approval.copy(files = files, revision = record?.revision, dirtyFiles = dirty.map { it.displayPath },
            acceptDisabled = !checkable || approval.scope.unshown.isNotEmpty(), dirtyMessage = message)
    }

    // ── what the server sends ─────────────────────────────────────────────────────────────────

    private fun parseChanges(value: Any?): List<FileUpdateChange> {
        val entries = value as? List<*> ?: return emptyList()
        if (entries.size > 256) return emptyList()
        return entries.map { entry ->
            val o = Json.asObject(entry) ?: return emptyList()
            val path = (o["path"] as? String)?.takeIf { it.isNotBlank() } ?: return emptyList()
            val diff = o["diff"] as? String ?: return emptyList()
            if (path.length > 4096 || diff.length > 1024 * 1024) return emptyList()
            val k = Json.asObject(o["kind"])
            val kind = when (k?.get("type") ?: o["kind"]) {
                "add" -> PatchKind.Add
                "delete" -> PatchKind.Delete
                "update" -> {
                    val move = k?.get("movePath") ?: k?.get("move_path")
                    if (move != null && (move !is String || move.isBlank())) return emptyList()
                    PatchKind.Update(move as? String)
                }
                else -> return emptyList()
            }
            FileUpdateChange(path, kind, diff)
        }
    }

    private fun ingestItem(params: Map<String, Any?>) {
        val item = Json.asObject(params["item"]) ?: return
        if (item["type"] != "fileChange") return
        val id = item["id"] as? String ?: return
        val thread = params["threadId"] as? String ?: return
        val turn = params["turnId"] as? String ?: return
        val status = item["status"] as? String ?: "inProgress"
        store(thread, id, turn, status, parseChanges(item["changes"]))
    }

    /** Stores a record; the revision moves only when the turn or the change list differs from the one held. */
    private fun store(thread: String, id: String, turn: String, status: String, changes: List<FileUpdateChange>) {
        val prev = items[itemKey(thread, id)]
        val total = storedChars - weight(prev?.changes.orEmpty()) + weight(changes)
        if ((prev == null && items.size >= 1024) || total > 16 * 1024 * 1024 || prev?.revision == Int.MAX_VALUE) {
            overloaded = true
            return
        }
        storedChars = total
        val revision = if (prev == null) 1 else if (prev.turnId != turn || prev.changes != changes) prev.revision + 1 else prev.revision
        items[itemKey(thread, id)] = FileChangeRecord(id, thread, turn, prev?.cwd ?: threadCwd[thread], status, changes, revision)
    }

    private fun text(params: Map<String, Any?>, key: String): String? =
        (params[key] as? String)?.takeIf { it.isNotBlank() }

    /** One notification or request from the server (after the filter). */
    fun handleServerMessage(message: Map<String, Any?>) {
        val method = message["method"] as? String ?: return
        val params = Json.asObject(message["params"]) ?: emptyMap()
        val id = message["id"]
        val validId = id is String || id is Number
        val events = ArrayList<ApprovalEvent>()
        synchronized(lock) {
            if (overloaded) return
            (params["threadId"] as? String)?.let { lastThread = it }
            if (validId) {
                if (pendingFiles.size + pendingCommands.size >= 256) { overloaded = true; return }
                when (method) {
                    "item/fileChange/requestApproval" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread == null || turn == null || item == null) return
                        val entry = PendingApproval(
                            ApprovalKind.FILE_CHANGE, id!!, thread, turn, item, text(params, "reason"),
                            grantRoot = text(params, "grantRoot"),
                            scope = ApprovalScope.of(method, params),
                        )
                        pendingFiles[key(id)] = entry
                        events.add(ApprovalEvent.Pending(fileCard(entry)))
                    }
                    "item/commandExecution/requestApproval" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread == null || turn == null || item == null) return
                        val network = Json.asObject(params["networkApprovalContext"]).orEmpty()
                        val entry = PendingApproval(
                            ApprovalKind.COMMAND, id!!, thread, turn, item, text(params, "reason"),
                            command = text(params, "command"), cwd = text(params, "cwd"),
                            networkHost = text(network, "host"), networkProtocol = text(network, "protocol"),
                            scope = ApprovalScope.of(method, params),
                        ).let { it.copy(acceptDisabled = it.scope.unshown.isNotEmpty()) }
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
                        if (tid != null && cwd != null) setThreadCwd(tid, cwd)
                    }
                    "item/started", "item/completed" -> ingestItem(params)
                    "item/fileChange/patchUpdated" -> {
                        val thread = params["threadId"] as? String
                        val turn = params["turnId"] as? String
                        val item = params["itemId"] as? String
                        if (thread != null && turn != null && item != null) {
                            val prev = items[itemKey(thread, item)]
                            store(thread, item, turn, prev?.status ?: "inProgress", parseChanges(params["changes"]))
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
                val fileItem = Json.asObject(params["item"])?.get("type") == "fileChange"
                if (method == "item/fileChange/patchUpdated" || (fileItem && (method == "item/started" || method == "item/completed"))) {
                    pendingFiles.values.forEach { events.add(ApprovalEvent.Updated(fileCard(it))) }
                }
                if (method == "item/completed" && fileItem) {
                    (params["threadId"] as? String)?.let { events.add(ApprovalEvent.ItemsChanged(it)) }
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

    /** Answers the exact file-change card the user saw. The first answer wins. */
    fun answerFileChange(card: PendingApproval, decision: String): AnswerResult =
        consumeFileChange(ApprovalIdentity(card.requestId, card.threadId, card.turnId, card.itemId),
            decision, ApprovalSource.PANEL, null, null, card)

    private fun consumeFileChange(target: ApprovalIdentity, decision: String, source: ApprovalSource,
                                  previewRecord: FileChangeRecord?, previewRequest: PendingApproval?,
                                  card: PendingApproval? = null): AnswerResult {
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        val result: AnswerResult
        synchronized(lock) {
            if (overloaded) return AnswerResult.Lost("sessionLimit")
            val k = key(target.requestId)
            val entry = pendingFiles[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.threadId != target.threadId || entry.turnId != target.turnId || entry.itemId != target.itemId) {
                return AnswerResult.Lost("identityMismatch")
            }
            if (entry.scope.unshown.isNotEmpty() && (decision == "accept" || decision == "acceptForSession")) {
                return AnswerResult.Lost("unshown")
            }
            val record = recordFor(entry)
            fun cardIsStale() = card != null &&
                (card.requestToken !== pendingFiles[k]?.requestToken || card.revision != recordFor(entry)?.revision)
            if (cardIsStale()) return AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
            if (decision == "accept" || decision == "acceptForSession") {
                val paths = record?.let(::changePaths).orEmpty()
                val files = paths.map { resolve(it, entry.threadId) }
                if (paths.isEmpty() || files.any { it == null }) {
                    host.notify(ApprovalEvent.Updated(fileCard(entry)))
                    return AnswerResult.Lost("noChangeDetails", message = ApprovalText.WAITING_FOR_DETAILS)
                }
                if (card != null && card.files != files.filterNotNull().map { it.displayPath }.distinct()) {
                    return AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
                }
                val dirty = files.filterNotNull().distinctBy { it.fsPath }.filter { buffers.isDirty(it.fsPath) }
                if (dirty.isNotEmpty()) {
                    val message = ApprovalText.saveOrRevertFirst(dirty[0].displayPath)
                    host.notify(ApprovalEvent.Updated(fileCard(entry)))
                    return AnswerResult.Lost("dirtyBuffer", dirty.map { it.displayPath }, message)
                }
            }
            // A buffer lookup may reenter the coordinator. Validate the displayed change again before sending.
            if (cardIsStale()) return AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
            if (pendingFiles[k] !== entry || (previewRecord != null &&
                    (entry !== previewRequest || items[itemKey(entry.threadId, entry.itemId)] !== previewRecord))) {
                return AnswerResult.Lost("staleDiff", message = ApprovalText.STALE_DIFF)
            }
            // Out of the pending set before the write: a second answer finds nothing and loses.
            pendingFiles.remove(k)
            if (!host.sendResponse(entry.requestId, decision)) {
                pendingFiles[k] = entry
                host.notify(ApprovalEvent.Updated(fileCard(entry)))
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

    /** The revision of an item's change list now, or null when none is held; a diff view records it when it opens. */
    fun revisionOf(threadId: String, itemId: String): Int? = synchronized(lock) { items[itemKey(threadId, itemId)]?.revision }

    /**
     * The diff toolbar's answer, bound to the request the diff was opened for and to the revision it
     * showed. A request that was resolved or replaced, or a patch that changed since, loses: nothing is sent.
     */
    fun answerFromDiff(threadId: String, itemId: String, decision: String, requestId: Any, revision: Int): AnswerResult {
        return synchronized(lock) {
            val p = pendingFiles[key(requestId)] ?: return AnswerResult.Lost("alreadyResolved")
            if (p.threadId != threadId || p.itemId != itemId) return AnswerResult.Lost("identityMismatch")
            val record = items[itemKey(threadId, itemId)] ?: return AnswerResult.Lost("staleDiff")
            if (record.revision != revision) return AnswerResult.Lost("staleDiff", message = ApprovalText.STALE_DIFF)
            consumeFileChange(ApprovalIdentity(requestId, threadId, p.turnId, itemId), decision, ApprovalSource.DIFF, record, p)
        }
    }

    class Preview internal constructor(val view: DiffView, internal val record: FileChangeRecord, val pending: PendingApproval?)
    fun answerFromDiff(preview: Preview, decision: String): AnswerResult {
        val p = preview.pending ?: return AnswerResult.Lost("alreadyResolved")
        return consumeFileChange(ApprovalIdentity(p.requestId, p.threadId, p.turnId, p.itemId), decision,
            ApprovalSource.DIFF, preview.record, p)
    }

    /** A command approval is answered in the panel only; only the four plain decisions are accepted. */
    fun answerCommand(target: ApprovalIdentity, decision: String): AnswerResult {
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        synchronized(lock) {
            if (overloaded) return AnswerResult.Lost("sessionLimit")
            val k = key(target.requestId)
            val entry = pendingCommands[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.threadId != target.threadId || entry.turnId != target.turnId || entry.itemId != target.itemId) {
                return AnswerResult.Lost("identityMismatch")
            }
            if (entry.scope.unshown.isNotEmpty() && (decision == "accept" || decision == "acceptForSession")) {
                return AnswerResult.Lost("unshown")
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
            pendingFiles.clear(); pendingCommands.clear(); items.clear(); threadCwd.clear(); lastThread = null; overloaded = false; storedChars = 0L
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

    /** The raw patches a view could not turn into two texts (path to patch text): the whole of a TextOnly, the leftover of a mixed one. */
    fun rawPatches(view: DiffView): List<Pair<String, String>> = when (view) {
        is DiffView.Files -> view.fallback
        is DiffView.TextOnly -> view.files
    }

    /** Items of a thread that carry changes, newest first and at most `limit`: what the panel lists for review once applied. */
    fun reviewableItems(threadId: String, limit: Int = 20): List<FileChangeRecord> = synchronized(lock) {
        items.values.filter { it.threadId == threadId && it.status == "completed" && it.changes.isNotEmpty() }.asReversed().take(limit)
    }

    fun reviewableThread(): String? = currentThread()

    /**
     * The proposed change of an item (disk on the left, disk plus diff on the right) while it is
     * pending; once applied, the current file on the right and the diff applied in reverse on the left.
     */
    fun diffView(threadId: String, itemId: String): DiffView? = preview(threadId, itemId)?.view

    fun preview(threadId: String, itemId: String): Preview? {
        val (record, pending) = synchronized(lock) {
            if (overloaded) return null
            val record = items[itemKey(threadId, itemId)] ?: return null
            val pending = pendingFiles.values.singleOrNull { it.threadId == threadId && it.itemId == itemId && it.turnId == record.turnId }
            record to pending
        }
        val applied = record.status == "completed"
        val views = ArrayList<FileView>()
        val fallback = ArrayList<Pair<String, String>>()
        for (c in record.changes) {
            val file = resolve(c.path, threadId) ?: return null
            val moveTarget = UnifiedDiff.moveTargetOf(c.kind)
            if (moveTarget != null && resolve(moveTarget, threadId) == null) return null
            val disk = try { fs.readText(file.fsPath) } catch (_: java.io.IOException) {
                fallback.add(file.displayPath to c.diff)
                continue
            }
            val out = if (applied) UnifiedDiff.applyReverse(disk, c) else UnifiedDiff.applyForward(disk, c)
            when (out) {
                is PatchOutcome.Failed -> fallback.add(file.displayPath to c.diff)
                is PatchOutcome.Ok -> views.add(
                    if (applied) FileView(file.displayPath, file.fsPath, out.content, disk ?: "")
                    else FileView(file.displayPath, file.fsPath, disk ?: "", out.content),
                )
            }
        }
        return Preview(if (views.isEmpty()) DiffView.TextOnly(fallback) else DiffView.Files(views, fallback), record, pending)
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
            if (overloaded) return UndoPlan(emptyList(), listOf(UndoSkipped("turn", Messages.text("sessionLimit"))))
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
                val now = try {
                    if (move != null && origin.fsPath != current.fsPath && read(origin.fsPath) != null) {
                        skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoNameTaken"))); continue
                    }
                    read(current.fsPath)
                } catch (_: java.io.IOException) {
                    skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoUnreadable"))); continue
                }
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
        val outcomes = if (plan.steps.isEmpty()) emptyList() else applier.apply(plan.steps)
        // A step the applier did not report counts as not done: nothing is claimed that was not confirmed.
        val applied = ArrayList<String>()
        val skipped = ArrayList(plan.skipped)
        for ((i, s) in plan.steps.withIndex()) {
            val o = outcomes.getOrNull(i)?.takeIf { it.displayPath == s.displayPath }
            if (o != null && o.done) applied.add(s.displayPath) else skipped.add(UndoSkipped(s.displayPath, o?.reason ?: Messages.text("undoNotApplied")))
        }
        val note = if (skipped.isNotEmpty()) ApprovalText.undoSkippedNote(skipped) else null
        return UndoResult(applied, skipped, note, applied.isNotEmpty() || outcomes.any { it.partial })
    }
}
