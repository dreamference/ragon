package ai.dreamference.ragon.ide

/** The editor's view of unsaved edits; a stand-in in tests, the document manager in the plugin. */
interface BufferState {
    /** True when the file at `fsPath` is open with edits not yet saved. */
    fun isDirty(fsPath: String): Boolean
}

/** What the coordinator needs of its host. */
interface ApprovalHost {
    /**
     * Writes `{ id, result: { decision }, seen }` to the bridge; false when it could not be written. `seen`: what the
     * card showed, which the bridge compares with the request that waits (ragon-rs/web/src/approvals.rs) and takes off.
     */
    fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean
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
    /** What happens to each file, in words, one entry for each change. */
    val operations: List<String> = emptyList(),
    val grantRoot: String? = null,
    val command: String? = null,
    val cwd: String? = null,
    val networkHost: String? = null,
    val networkProtocol: String? = null,
    val revision: Int? = null,
    internal val requestToken: Any = Any(),
    /** The request as it came. A command card is read from it again when the item it names changes. */
    internal val params: Map<String, Any?> = emptyMap(),
    val dirtyFiles: List<String> = emptyList(),
    /** Accept waits for the change details and needs a request that is shown whole and offers it. Unsaved edits do not set it: they are checked when Accept is pressed. */
    val acceptDisabled: Boolean = false,
    val dirtyMessage: String? = null,
    /** What else the request asks for, and what of it the card cannot show whole. */
    val scope: ApprovalScope = ApprovalScope(),
    /** Where the paths of the change list led when the card was made. */
    internal val places: Places = emptyMap(),
    /** What was known when the request came. */
    internal val asked: Asked = Asked.SPENT,
)

/**
 * What a request is judged by, made when it first comes and never again for its id: what is carried out is what the
 * item was then. Later news can take Accept away and never give it.
 */
data class Asked(
    /** `digestOf` the message; null when nothing more under this id can be approved. */
    val request: String?,
    /** `newsOf` the item; null when nothing had been said of it. */
    val news: Int?,
    /** The fields an approval needs and that could not be relied on then. */
    val lacks: List<String>,
) {
    internal companion object {
        /** An id that has had its question. */
        val SPENT = Asked(null, null, listOf("id"))
    }
}

/** What an item was said to be. [OTHER]: neither of the two, or not always the same. */
internal enum class ItemKind { COMMAND, CHANGE, OTHER }

/** Each path of a change list, as the server wrote it, and the file it is; null for one that is not in the project. */
internal typealias Places = Map<String, ResolvedFile?>

/**
 * The item a request or a message is about. A turn of its own: another turn's item of the same name says nothing of it.
 * A null part is one the message did not name.
 */
internal data class ItemKey(val thread: String?, val turn: String?, val item: String?) {
    val whole: Boolean get() = thread != null && turn != null && item != null

    /** Whether a message with this key may be about `other`. */
    fun covers(other: ItemKey): Boolean = (thread == null || thread == other.thread) &&
        (turn == null || turn == other.turn) && (item == null || item == other.item)

    /** The keys with a part left out that cover this one. */
    fun wider(): List<ItemKey> = listOf(thread, null).flatMap { a -> listOf(turn, null).flatMap { b -> listOf(item, null).map { ItemKey(a, b, it) } } } - this
}

internal val PendingApproval.key get() = ItemKey(threadId, turnId, itemId)
/** What the server keeps its one waiting question by, within a turn. */
internal val PendingApproval.call: Any get() = params["approvalId"] ?: itemId
internal val FileChangeRecord.key get() = ItemKey(threadId, turnId, id)

enum class ApprovalSource { PANEL, DIFF }

sealed interface AnswerResult {
    data class Won(val requestId: Any, val decision: Any, val source: ApprovalSource) : AnswerResult
    data class Lost(val reason: String, val dirtyFiles: List<String> = emptyList(), val message: String? = null) : AnswerResult
}

data class UndoStep(
    val displayPath: String,
    val currentPath: String,
    val beforePath: String,
    val currentDiskPath: String,
    val beforeDiskPath: String,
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
    /** `inProgress`, or one of [ENDED]; [UNREADABLE] for any other and for one that was not told. */
    val status: String,
    val changes: List<FileUpdateChange>,
    /** Bumped whenever the change list differs from the one before: a diff toolbar is bound to the revision it showed. */
    val revision: Int = 1,
    /** Bumped whenever the change list or the status differs from the one before. */
    val news: Int = 1,
) {
    companion object {
        const val UNREADABLE = ""
        const val IN_PROGRESS = "inProgress"
        /** The statuses of a change that is over: nothing of it waits for an answer, and it does not begin again. */
        val ENDED = setOf("completed", "failed", "declined")

        /** A change that ended does not begin again, whatever is said of it later. */
        fun after(before: String?, now: String): String = if (before != null && before in ENDED && now !in ENDED) before else now

        fun statusOf(value: Any?): String = (value as? String)?.takeIf { it == IN_PROGRESS || it in ENDED } ?: UNREADABLE
    }
}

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
                "notOffered" -> "approvalNotOffered"
                "diffNotWhole" -> "diffNotWhole"
                else -> "approvalRefused"
            },
        )

    fun saveOrRevertFirst(file: String) = Messages.text("saveOrRevertFirst", "file" to ApprovalScope.plainLine(file))
    fun undoSkippedNote(skipped: List<UndoSkipped>) =
        Messages.text("notUndone", "list" to skipped.joinToString("; ") { "${it.path} (${it.reason})" })
    val NO_ACTIVE_THREAD get() = Messages.text("noActiveThread")
    val NO_TURN_TO_UNDO get() = Messages.text("noTurnToUndo")
    val WAITING_FOR_DETAILS get() = Messages.text("waitingForDetails")

    /**
     * What a card shows, from top to bottom. A value in a line of the card's own has its line breaks written out; the
     * line breaks in one are the card's, between the places of one permission. The command keeps its own, so it is a
     * part of another kind and never stands in a line of the card's.
     */
    sealed interface CardPart {
        data class Line(val text: String) : CardPart
        data class Command(val text: String) : CardPart
    }

    fun card(approval: PendingApproval): List<CardPart> = buildList {
        fun line(text: String) { add(CardPart.Line(text)) }
        val command = approval.command?.let { CardPart.Command(ApprovalScope.plainText(it)) }
        val host = approval.networkHost?.let(ApprovalScope::plainLine)
        // First, so a long file list never hides what blocks Accept.
        approval.dirtyMessage?.let(::line)
        if (approval.scope.unshown.isNotEmpty()) {
            line(Messages.text("cardNotWhole", "fields" to approval.scope.unshown.joinToString()))
        } else if (approval.scope.refusal("accept") != null) {
            line(Messages.text("approvalNotOffered"))
        }
        when {
            approval.kind == ApprovalKind.FILE_CHANGE -> {
                line(Messages.text("wantsChangeFiles"))
                approval.operations.flatMap { it.split("\n") }.forEach(::line)
            }
            host != null -> {
                val protocol = approval.networkProtocol?.let { " (${ApprovalScope.plainLine(it)})" }.orEmpty()
                line(Messages.text("wantsNetwork", "host" to "$host$protocol"))
                command?.let { line(Messages.text("cardCommand")); add(it) }
            }
            else -> {
                line(Messages.text("wantsCommand"))
                command?.let(::add)
            }
        }
        approval.cwd?.let { line(Messages.text("cardFolder", "cwd" to ApprovalScope.plainLine(it))) }
        approval.reason?.let { line(Messages.text("cardReason", "reason" to ApprovalScope.plainLine(it))) }
        approval.grantRoot?.let { line(Messages.text("cardGrant", "root" to ApprovalScope.plainLine(it))) }
        approval.scope.lines.forEach(::line)
    }

    /** One change in words. `name` gives the name of a path as the card shows it. */
    fun operation(change: FileUpdateChange, name: (String) -> String): String {
        val path = ApprovalScope.plainLine(name(change.path))
        return when (change.kind) {
            PatchKind.Add -> Messages.text("cardCreate", "file" to path)
            PatchKind.Delete -> Messages.text("cardDelete", "file" to path)
            is PatchKind.Update -> when (val to = UnifiedDiff.moveTargetOf(change.kind)) {
                null -> Messages.text("cardChange", "file" to path)
                else -> Messages.text("cardMove", "from" to path, "to" to ApprovalScope.plainLine(name(to)))
            }
        }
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
    private val items = LinkedHashMap<ItemKey, FileChangeRecord>()
    private val runningTurns = HashMap<String, String>()
    private val undoneTurns = HashSet<Pair<String, String>>()
    private var applyingUndo: Pair<String, String>? = null

    /**
     * The command of an item, and its status as in [FileChangeRecord]. The revision moves whenever one of the two differs
     * from the one before, also back to an older one.
     */
    private class CommandRecord(val command: ItemCommand, val status: String, val revision: Int)

    /**
     * The `commandExecution` items: a network request names one and leaves its command out. A message that left a part
     * of the key out is here too, unreadable: it stands for every item it may be about that has no record of its own.
     */
    private val commands = LinkedHashMap<ItemKey, CommandRecord>()
    /** The ones whose text is held, oldest first. */
    private val commandTexts = LinkedHashMap<ItemKey, Int>()
    private var commandChars = 0L
    /** Set when an item could not be kept: from then on a request that names an unknown item is not shown whole. */
    private var commandsLost = false
    /** What each item was said to be, also one this class keeps nothing else of. A message that left a part of the key out speaks for every item it may be about. */
    private val kinds = HashMap<ItemKey, ItemKind>()
    /** Set when an item could not be kept: from then on one that is not here may have been anything. */
    private var kindsLost = false
    /** By request id, also of requests that were answered or could not be read: a session gives an id to one request. */
    private val askedFor = HashMap<String, Asked>()
    /** The requests an approval was sent for and that have not ended, by request id: the bridge may still refuse it. */
    private val approved = HashMap<String, PendingApproval>()
    /**
     * The folder each thread works in, as the server said it last; [UNREADABLE_FOLDER] when that could not be read. The
     * server says it when a thread starts: one that is not here has no folder a relative path could start from.
     */
    private val threadCwd = HashMap<String, String>()
    /** The thread the server spoke of last: the one "Review changes" and "Undo" act on when none is named. */
    @Volatile var lastThread: String? = null
        private set

    private fun currentThread(): String? = activeThread() ?: lastThread

    private fun key(id: Any): String = Json.stringify(id)
    /** The item a message is about; `item`: its id. */
    private fun keyOf(params: Map<String, Any?>, item: Any?) = ItemKey(params["threadId"] as? String, params["turnId"] as? String, item as? String)

    fun pendingFileApprovals(): List<PendingApproval> = synchronized(lock) { pendingFiles.values.map(::fileCard) }
    fun pendingCommandApprovals(): List<PendingApproval> = synchronized(lock) { pendingCommands.values.map(::commandCard) }
    fun setThreadCwd(threadId: String, cwd: String) = synchronized(lock) {
        if (threadId !in threadCwd && threadCwd.size >= 1024) overloaded = true
        else if (!overloaded) threadCwd[threadId] = cwd
    }
    private fun cwdOf(threadId: String?): String? = threadId?.let { threadCwd[it] ?: UNREADABLE_FOLDER }

    fun resolve(raw: String, threadId: String?): ResolvedFile? =
        WorkspaceFiles.resolve(raw, roots(), synchronized(lock) { cwdOf(threadId) }, fs)

    /** All paths of a change list in one state of the thread: a message in between cannot give one card or window two folders. */
    private fun placesOf(record: FileChangeRecord): Places {
        val folders = roots()
        val cwd = synchronized(lock) { cwdOf(record.threadId) }
        return changePaths(record).associateWith { WorkspaceFiles.resolve(it, folders, cwd, fs) }
    }

    private fun changePaths(record: FileChangeRecord): List<String> = record.changes.flatMap { change ->
        listOfNotNull(change.path, UnifiedDiff.moveTargetOf(change.kind))
    }.distinct()

    private fun operation(change: FileUpdateChange, places: Places): String =
        ApprovalText.operation(change) { places[it]?.displayPath ?: it }

    private fun operations(record: FileChangeRecord?, places: Places): List<String> =
        record?.changes.orEmpty().map { operation(it, places) }

    /** Every path a record's changes touch (and move to) that resolves inside the project. */
    private fun touched(record: FileChangeRecord): List<ResolvedFile> =
        placesOf(record).values.filterNotNull().distinctBy { it.fsPath }

    private fun recordFor(approval: PendingApproval): FileChangeRecord? = items[approval.key]

    /** The files of a change request; null when its change list is not known or one of them is not in the project. */
    private fun filesOf(approval: PendingApproval): List<ResolvedFile>? {
        val files = recordFor(approval)?.let(::placesOf).orEmpty().values.map { it ?: return null }
        return files.distinctBy { it.fsPath }.takeIf { it.isNotEmpty() }
    }

    /** Every message about an item adds what it says the item is. Two that differ are never one again. */
    private fun sawKind(key: ItemKey, kind: ItemKind) {
        val before = kinds[key]
        when {
            before != null -> if (before != kind) kinds[key] = ItemKind.OTHER
            kinds.size < MAX_ITEMS -> kinds[key] = kind
            else -> {
                kindsLost = true
                // It may have been about one that is here.
                for (known in kinds.keys.filter { key.covers(it) }) if (kinds[known] != kind) kinds[known] = ItemKind.OTHER
            }
        }
    }

    /** What an item is, by every message that was or may have been about it; null when there was none. */
    private fun kindOf(key: ItemKey): ItemKind? {
        if (kindsLost && key !in kinds) return ItemKind.OTHER
        val said = (key.wider() + key).mapNotNullTo(HashSet()) { kinds[it] }
        return if (said.size > 1) ItemKind.OTHER else said.firstOrNull()
    }

    /**
     * What an approval needs to know of the item and cannot rely on now, as names of fields. An item nobody spoke of
     * takes nothing from a command, which stands for itself; a change without one has no files, which [filesOf] says.
     */
    private fun lacks(approval: PendingApproval): List<String> {
        val kind = kindOf(approval.key) ?: return emptyList()
        val file = approval.kind == ApprovalKind.FILE_CHANGE
        if (kind != if (file) ItemKind.CHANGE else ItemKind.COMMAND) return listOf("itemId")
        val status = if (file) recordFor(approval)?.status else commands[approval.key]?.status
        return listOfNotNull("status".takeIf { status != FileChangeRecord.IN_PROGRESS })
    }

    /** The request's fields with what it is about as that is now, and as it was when it came: the item's command, or its files. */
    private fun scopeOf(approval: PendingApproval): ApprovalScope {
        val asked = approval.asked
        val changed = asked.request != null && asked.news != newsOf(approval)
        val scope: ApprovalScope
        val more: List<String>
        if (approval.kind == ApprovalKind.COMMAND) {
            scope = ApprovalScope.of("item/commandExecution/requestApproval", approval.params, commandOf(approval)?.command)
            more = asked.lacks + listOfNotNull("command".takeIf { changed })
        } else {
            scope = approval.scope
            val names = filesOf(approval).orEmpty().map { it.fsPath to ApprovalScope.atAGlance(it.displayPath) }
            // With no files there is nothing to accept, and the card says so in words of its own.
            more = if (names.isEmpty()) emptyList() else asked.lacks + listOfNotNull("changes".takeIf { changed || ApprovalScope.readsTheSame(names) })
        }
        val unshown = (more + lacks(approval)).distinct() - scope.unshown.toSet()
        return if (unshown.isEmpty()) scope else scope.copy(unshown = scope.unshown + unshown)
    }

    /** Which news of the item a request is about. A command of its own needs none: the first message of an item it came before is no change. */
    private fun newsOf(approval: PendingApproval): Int? = when {
        approval.kind == ApprovalKind.FILE_CHANGE -> recordFor(approval)?.news
        text(approval.params, "command") == null -> commandOf(approval)?.revision
        else -> commands[approval.key]?.revision ?: 1
    }

    /**
     * The request with what it is judged by. Only the first message under an id makes that; the same one again finds it,
     * and any other under the id leaves nothing there that can be approved. `request`: null when it is not one for here.
     */
    private fun judged(id: String, digest: String, request: PendingApproval?): PendingApproval? {
        val known = askedFor[id]
        val asked = when {
            known == null && askedFor.size < MAX_REQUESTS && request != null -> Asked(digest, newsOf(request),
                lacks(request) + listOfNotNull("changes".takeIf { request.kind == ApprovalKind.FILE_CHANGE && filesOf(request) == null }))
            known == null && askedFor.size < MAX_REQUESTS -> Asked.SPENT
            known != null && known.request == digest -> known
            else -> Asked.SPENT
        }
        if (known != null || askedFor.size < MAX_REQUESTS) askedFor[id] = asked
        return request?.copy(asked = asked)
    }

    /** The id of a request that waits no more: whatever comes under it later is not that question again. */
    private fun spend(id: String) { if (id in askedFor) askedFor[id] = Asked.SPENT }

    /** One for all messages that say the same, in whatever order the members of their objects come. */
    private fun digestOf(message: Map<String, Any?>): String {
        val text = Json.stringify(Json.ordered(listOf(message["method"], message["params"])))
        // Each letter as it is: half a character has no form of its own in UTF-8.
        val bytes = java.nio.ByteBuffer.allocate(2 * text.length).also { it.asCharBuffer().put(text) }.array()
        return java.security.MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
    }

    /**
     * The one rule for an answer, as a reason code; null when it may be given. An answer that approves needs a request
     * that is shown whole and offers it. The card's button and the diff's button ask this, and what sends the answer
     * asks it again when it goes out. `diff`: the window the answer comes from, which has to show the whole request itself.
     */
    private fun refusal(approval: PendingApproval, decision: String, diff: DiffSource? = null): String? = when {
        decision !in ApprovalScope.APPROVING -> null
        overloaded -> "sessionLimit"
        else -> scopeOf(approval).refusal(decision)
            ?: if (approval.kind == ApprovalKind.FILE_CHANGE && filesOf(approval) == null) "noChangeDetails"
            else if (diff != null && !diff.showsAllOf(approval)) "diffNotWhole"
            else null
    }

    /** The change list a diff was built from, the files it was built with, and what it could show of it. */
    private class DiffSource(val record: FileChangeRecord, val places: Places, val view: DiffView?) {
        /** Each file has a window of its own, which shows its two texts and nothing else of the request. */
        fun showsAllOf(approval: PendingApproval): Boolean =
            record.changes.size == 1 && record.status == FileChangeRecord.IN_PROGRESS &&
                view is DiffView.Files && view.files.size == 1 && view.fallback.isEmpty() &&
                approval.reason == null && approval.grantRoot == null && approval.scope.lines.isEmpty()
    }

    /**
     * Why Accept is off for want of the change details: for now, or for good. It is for good when what was known as the
     * request came does not allow it, or the item has been told otherwise since: no later news gives Accept back then.
     */
    private fun noDetails(approval: PendingApproval): String {
        val asked = approval.asked
        val never = overloaded || asked.lacks.isNotEmpty() || approval.scope.refusal("accept") != null ||
            (asked.request != null && asked.news != newsOf(approval))
        return if (never) Messages.text("declineOnly") else ApprovalText.WAITING_FOR_DETAILS
    }

    private fun fileCard(approval: PendingApproval): PendingApproval {
        val record = recordFor(approval)
        val places = record?.let(::placesOf).orEmpty()
        val shown = places.map { (path, file) -> file?.displayPath ?: path }.distinct()
        val files = if (overloaded) null else filesOf(approval)
        val dirty = files.orEmpty().filter { buffers.isDirty(it.fsPath) }
        val message = when {
            files == null -> noDetails(approval)
            dirty.isNotEmpty() -> ApprovalText.saveOrRevertFirst(dirty.first().displayPath)
            else -> null
        }
        return approval.copy(files = shown, operations = operations(record, places), places = places, revision = record?.revision,
            dirtyFiles = dirty.map { it.displayPath }, scope = scopeOf(approval),
            acceptDisabled = refusal(approval, "accept") != null, dirtyMessage = message)
    }

    /** The command of the item a request names, when it has none of its own. */
    private fun commandOf(approval: PendingApproval): CommandRecord? {
        if (text(approval.params, "command") != null) return null
        commands[approval.key]?.let { return it }
        return if (commandsLost || approval.key.wider().any { it in commands }) CommandRecord(ItemCommand(null), FileChangeRecord.UNREADABLE, 0) else null
    }

    /** A command request as it is now: with the command of the item it names, when it has none of its own. */
    private fun commandCard(approval: PendingApproval): PendingApproval {
        val known = commandOf(approval)
        return approval.copy(command = text(approval.params, "command") ?: known?.command?.text, revision = known?.revision,
            scope = scopeOf(approval), acceptDisabled = refusal(approval, "accept") != null)
    }

    // ── what the server sends ─────────────────────────────────────────────────────────────────

    private fun onlyKeys(value: Map<String, Any?>, vararg known: String) = value.all { (key, v) -> key in known || v == null }

    /** The change list, or none at all when any part of any entry is not understood: the rest would pass for the whole. */
    private fun parseChanges(value: Any?): List<FileUpdateChange> {
        val entries = value as? List<*> ?: return emptyList()
        if (entries.size > 256) return emptyList()
        return entries.map { entry ->
            val o = Json.asObject(entry)?.takeIf { onlyKeys(it, "path", "kind", "diff") } ?: return emptyList()
            val path = (o["path"] as? String)?.takeIf { it.isNotBlank() } ?: return emptyList()
            val diff = o["diff"] as? String ?: return emptyList()
            if (path.length > 4096 || diff.length > 1024 * 1024) return emptyList()
            val k = Json.asObject(o["kind"]) ?: return emptyList()
            // Only an update can also move the file.
            val kind = when (k["type"]) {
                "add" -> if (onlyKeys(k, "type")) PatchKind.Add else return emptyList()
                "delete" -> if (onlyKeys(k, "type")) PatchKind.Delete else return emptyList()
                "update" -> {
                    if (!onlyKeys(k, "type", "move_path", "movePath")) return emptyList()
                    val move = k["move_path"] ?: k["movePath"]
                    if (move != null && (move !is String || move.isBlank())) return emptyList()
                    if (k["movePath"] != null && k["movePath"] != move) return emptyList()
                    PatchKind.Update(move as? String)
                }
                else -> return emptyList()
            }
            FileUpdateChange(path, kind, diff)
        }
    }

    /** An item that is of another kind now, or of one that cannot be read, is no longer the change or the command it was. */
    private fun ingestItem(params: Map<String, Any?>) {
        val item = Json.asObject(params["item"]).orEmpty()
        val key = keyOf(params, item["id"])
        val type = item["type"] as? String
        sawKind(key, when (type) { "commandExecution" -> ItemKind.COMMAND; "fileChange" -> ItemKind.CHANGE; else -> ItemKind.OTHER })
        when {
            type == "commandExecution" -> storeCommand(key, (item["command"] as? String)?.takeIf { it.isNotBlank() }, FileChangeRecord.statusOf(item["status"]))
            type == null || key in commands -> storeCommand(key, null, FileChangeRecord.UNREADABLE)
        }
        when {
            type == "fileChange" -> storeChanges(key, FileChangeRecord.statusOf(item["status"]), item["changes"])
            type == null || key in items -> storeChanges(key, FileChangeRecord.UNREADABLE, null)
        }
    }

    /** Where a thread works now. A message that does not name the thread may be about any. Returns whose folder it is. */
    private fun ingestFolder(thread: Any?, cwd: Any?): ItemKey? {
        val folder = cwd as? String ?: UNREADABLE_FOLDER
        if (thread is String) {
            if (threadCwd[thread] == folder) return null
            setThreadCwd(thread, folder)
            return ItemKey(thread, null, null)
        }
        threadCwd.replaceAll { _, _ -> UNREADABLE_FOLDER }
        return ItemKey(null, null, null)
    }

    /**
     * What waits no more once a turn ended or began: the server drops what a turn asked at its end and at the start of
     * another, and says so to nobody. A message that leaves out whose turn it is may be about any.
     */
    private fun endedByTurn(method: String, params: Map<String, Any?>, of: Collection<PendingApproval>): List<PendingApproval> {
        val thread = params["threadId"] as? String
        val turn = Json.asObject(params["turn"])?.get("id") as? String
        return of.filter {
            (thread == null || thread == it.threadId) &&
                if (method == "turn/completed") turn == null || turn == it.turnId else turn != it.turnId
        }
    }

    private fun waiting(): List<PendingApproval> = pendingFiles.values + pendingCommands.values

    private fun end(approval: PendingApproval, why: String): ApprovalEvent {
        val id = key(approval.requestId)
        pendingFiles.remove(id) ?: pendingCommands.remove(id)
        spend(id)
        return ApprovalEvent.Resolved(approval.requestId, null, why)
    }

    /** A message that does not name its thread, turn or item is not read, and what it may be about is no longer known. */
    private fun storeChanges(key: ItemKey, status: String, changes: Any?) {
        if (key.whole) return store(key, status, parseChanges(changes))
        for (record in items.values.filter { key.covers(it.key) }) store(record.key, record.status, emptyList())
    }

    /** The same for a command. An item that comes later is covered too, until a message names it in full. */
    private fun storeCommand(key: ItemKey, command: String?, status: String) {
        if (key.whole) return keep(key, command, status)
        for (known in commands.keys.filter { key.covers(it) }) keep(known, null, FileChangeRecord.UNREADABLE)
        keep(key, null, FileChangeRecord.UNREADABLE)
    }

    /**
     * Keeps the item's command. Of the oldest items only the text goes, not that there was one, so a request that
     * names such an item is refused and never shown without its command. Other approvals are not touched by this limit.
     */
    private fun keep(key: ItemKey, command: String?, status: String) {
        val before = commands[key]
        if (before == null && commands.size >= MAX_COMMANDS) { commandsLost = true; return }
        val now = FileChangeRecord.after(before?.status, status)
        if (before == null || before.status != now || before.command.text != command) {
            commands[key] = CommandRecord(ItemCommand(command), now, (before?.revision ?: 0) + 1)
        }
        commandChars -= commandTexts.remove(key) ?: 0
        if (command == null) return
        commandTexts[key] = command.length
        commandChars += command.length
        while (commandTexts.size > MAX_COMMAND_TEXTS || commandChars > MAX_COMMAND_CHARS) commandTexts.keys.first().let { keep(it, null, commands.getValue(it).status) }
    }

    /** Stores a record; the revision moves only when the change list differs from the one held. */
    private fun store(key: ItemKey, status: String, changes: List<FileUpdateChange>) {
        val prev = items[key]
        val total = storedChars - weight(prev?.changes.orEmpty()) + weight(changes)
        if ((prev == null && items.size >= 1024) || total > 16 * 1024 * 1024 || prev?.revision == Int.MAX_VALUE) {
            overloaded = true
            return
        }
        storedChars = total
        val now = FileChangeRecord.after(prev?.status, status)
        val revision = if (prev == null) 1 else if (prev.changes != changes) prev.revision + 1 else prev.revision
        val news = if (prev == null) 1 else if (prev.changes != changes || prev.status != now) prev.news + 1 else prev.news
        val (thread, turn, item) = key
        items[key] = FileChangeRecord(item!!, thread!!, turn!!, prev?.cwd ?: threadCwd[thread], now, changes, revision, news)
    }

    private fun text(params: Map<String, Any?>, key: String): String? =
        (params[key] as? String)?.takeIf { it.isNotBlank() }

    /** The reason, also one of blanks: it is part of the request. */
    private fun reason(params: Map<String, Any?>): String? = (params["reason"] as? String)?.takeIf { it.isNotEmpty() }

    /**
     * What the card of a request showed, as the bridge holds it (`Asked::seen` in `approvals.rs`): an approval passes
     * only while this says what the request asks. Asked for at the moment of sending, when the card is known to be as it is now.
     */
    private fun seen(entry: PendingApproval): Map<String, Any?> {
        val file = entry.kind == ApprovalKind.FILE_CHANGE
        val item = if (file) recordFor(entry)?.changes?.takeIf { it.isNotEmpty() }?.let { changes -> mapOf("changes" to changes.map(::said)) }
        else if ((entry.params["command"] as? String).isNullOrEmpty()) commandOf(entry)?.command?.text?.let { mapOf("command" to it) }
        else null
        return linkedMapOf("method" to if (file) "item/fileChange/requestApproval" else "item/commandExecution/requestApproval",
            "params" to entry.params, "item" to item)
    }

    /** One change without its text. */
    private fun said(change: FileUpdateChange): Map<String, Any?> = mapOf("path" to change.path, "kind" to when (val kind = change.kind) {
        PatchKind.Add -> mapOf("type" to "add")
        PatchKind.Delete -> mapOf("type" to "delete")
        is PatchKind.Update -> mapOf("type" to "update") + (kind.movePath?.let { mapOf("move_path" to it) } ?: emptyMap())
    })

    /**
     * The bridge did not pass an approval on: its request still waits at the server, and only its card can decline it.
     * It cannot be approved again, since its id has had its question. A refused decline brings nothing back: that says
     * that nothing waits.
     */
    private fun bringBack(id: Any) {
        val card = synchronized(lock) {
            val k = key(id)
            val entry = approved.remove(k)?.copy(requestToken = Any(), asked = Asked.SPENT) ?: return
            if (entry.kind == ApprovalKind.FILE_CHANGE) fileCard(entry).also { pendingFiles[k] = entry }
            else commandCard(entry).also { pendingCommands[k] = entry }
        }
        host.notify(ApprovalEvent.Pending(card))
    }

    /** One notification or request from the server (after the filter), or what the bridge says of an answer. */
    fun handleServerMessage(message: Map<String, Any?>) {
        val method = message["method"] as? String
        if (method == null) {
            if (isRefusal(message)) message["id"]?.let(::bringBack)
            return
        }
        val params = Json.asObject(message["params"]) ?: emptyMap()
        val id = message["id"]
        val validId = id is String || id is Number
        val events = ArrayList<ApprovalEvent>()
        synchronized(lock) {
            if (overloaded) return
            (params["threadId"] as? String)?.let { lastThread = it }
            if (validId) {
                // One id has one answer, and it now goes to this request, whatever it asks and whether or not it can be
                // read: the one that waited under the id has ended.
                val k = key(id!!)
                (pendingFiles.remove(k) ?: pendingCommands.remove(k))?.let { events.add(ApprovalEvent.Resolved(id, null, "replaced")) }
                approved.remove(k)
                if (pendingFiles.size + pendingCommands.size >= 256) overloaded = true
                else judged(k, digestOf(message), readRequest(id, method, params))?.let { request ->
                    // The server keeps one waiting question for each call of a turn: an answer to an older one would reach this one.
                    val older = { it: PendingApproval -> it.threadId == request.threadId && it.turnId == request.turnId && it.call == request.call }
                    waiting().filter(older).forEach { events.add(end(it, "replaced")) }
                    approved.values.removeIf(older)
                    val file = request.kind == ApprovalKind.FILE_CHANGE
                    (if (file) pendingFiles else pendingCommands)[k] = request
                    events.add(ApprovalEvent.Pending(if (file) fileCard(request) else commandCard(request)))
                }
            } else {
                when (method) {
                    "thread/started", "thread/settings/updated" -> {
                        val t = Json.asObject(params[if (method == "thread/started") "thread" else "threadSettings"])
                        // The paths of a waiting request may be other files now.
                        ingestFolder(t?.get("id") ?: params["threadId"], t?.get("cwd"))?.let { of ->
                            pendingFiles.values.filter { of.covers(it.key) }.forEach { events.add(ApprovalEvent.Updated(fileCard(it))) }
                        }
                    }
                    "turn/started", "turn/completed" -> {
                        val thread = params["threadId"] as? String
                        val turn = Json.asObject(params["turn"])?.get("id") as? String
                        if (thread != null && turn != null) {
                            if (method == "turn/completed") runningTurns.remove(thread, turn)
                            else if (thread in runningTurns || runningTurns.size < 1024) runningTurns[thread] = turn
                            else overloaded = true
                        }
                        endedByTurn(method, params, waiting()).forEach { events.add(end(it, "server")) }
                        approved.values.removeAll(endedByTurn(method, params, approved.values).toSet())
                    }
                    "item/started", "item/completed" -> ingestItem(params)
                    "item/fileChange/patchUpdated" -> {
                        val key = keyOf(params, params["itemId"])
                        sawKind(key, ItemKind.CHANGE)
                        storeChanges(key, items[key]?.status ?: FileChangeRecord.UNREADABLE, params["changes"])
                    }
                    "serverRequest/resolved" -> {
                        val rid = params["requestId"]
                        if (rid != null) {
                            val k = key(rid)
                            val gone = pendingFiles.remove(k) ?: pendingCommands.remove(k)
                            approved.remove(k)
                            spend(k)
                            if (gone != null) events.add(ApprovalEvent.Resolved(rid, null, "server"))
                        }
                    }
                }
                val item = Json.asObject(params["item"])
                val fileItem = item?.get("type") == "fileChange"
                if (method == "item/started" || method == "item/completed") {
                    val about = keyOf(params, item?.get("id"))
                    pendingCommands.values.filter { about.covers(it.key) }.forEach { events.add(ApprovalEvent.Updated(commandCard(it))) }
                    pendingFiles.values.filter { fileItem || about.covers(it.key) }.forEach { events.add(ApprovalEvent.Updated(fileCard(it))) }
                }
                if (method == "item/fileChange/patchUpdated") {
                    val about = keyOf(params, params["itemId"])
                    pendingCommands.values.filter { about.covers(it.key) }.forEach { events.add(ApprovalEvent.Updated(commandCard(it))) }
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

    /** An approval request; null for another request, and for one that does not name its thread, turn and item. */
    private fun readRequest(id: Any, method: String, params: Map<String, Any?>): PendingApproval? {
        val (thread, turn, item) = keyOf(params, params["itemId"])
        if (thread == null || turn == null || item == null) return null
        return when (method) {
            "item/fileChange/requestApproval" -> PendingApproval(
                ApprovalKind.FILE_CHANGE, id, thread, turn, item, reason(params),
                grantRoot = text(params, "grantRoot"),
                params = params,
                scope = ApprovalScope.of(method, params),
            )
            "item/commandExecution/requestApproval" -> {
                val network = Json.asObject(params["networkApprovalContext"]).orEmpty()
                PendingApproval(
                    ApprovalKind.COMMAND, id, thread, turn, item, reason(params),
                    cwd = text(params, "cwd"),
                    networkHost = text(network, "host"), networkProtocol = text(network, "protocol"),
                    params = params,
                )
            }
            else -> null
        }
    }

    /** An edit that landed without a request on a file with unsaved edits: the editor keeps the buffer; the user is warned. */
    private fun warnDirtyUnapproved(params: Map<String, Any?>, events: MutableList<ApprovalEvent>) {
        val item = Json.asObject(params["item"]) ?: return
        if (item["type"] != "fileChange" || item["status"] != "completed") return
        val record = items[keyOf(params, item["id"])] ?: return
        if (pendingFiles.values.any { it.key == record.key }) return
        val dirty = touched(record).filter { buffers.isDirty(it.fsPath) }
        if (dirty.isNotEmpty()) {
            events.add(ApprovalEvent.DirtyWarning(record.threadId, record.id, dirty.map { it.displayPath }, Messages.text("dirtyWarning", "files" to dirty.joinToString { ApprovalScope.plainLine(it.displayPath) })))
        }
    }

    // ── what the user answers ─────────────────────────────────────────────────────────────────

    private val fileDecisions = setOf("accept", "acceptForSession", "decline", "cancel")

    /** Answers the exact file-change card the user saw. The first answer wins. */
    fun answerFileChange(card: PendingApproval, decision: String): AnswerResult =
        consumeFileChange(card, decision, null)

    /** `shown`: the request as the card drew it or, with `diff`, the one its window was opened for. */
    private fun consumeFileChange(shown: PendingApproval, decision: String, diff: DiffSource?): AnswerResult {
        val card = shown.takeIf { diff == null }
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        val result: AnswerResult
        synchronized(lock) {
            if (overloaded && decision in ApprovalScope.APPROVING) return AnswerResult.Lost("sessionLimit")
            val k = key(shown.requestId)
            val entry = pendingFiles[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.key != shown.key) {
                return AnswerResult.Lost("identityMismatch")
            }
            fun stale(): AnswerResult.Lost? = when {
                card != null && (card.requestToken !== pendingFiles[k]?.requestToken || card.revision != recordFor(entry)?.revision) ->
                    AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
                pendingFiles[k] !== entry || (diff != null && !isNow(diff, entry, shown)) ->
                    AnswerResult.Lost("staleDiff", message = ApprovalText.STALE_DIFF)
                else -> null
            }
            fun refused(): AnswerResult.Lost? = when (val reason = refusal(entry, decision, diff)) {
                null -> null
                "noChangeDetails" -> AnswerResult.Lost(reason, message = noDetails(entry))
                else -> AnswerResult.Lost(reason)
            }
            /** The card names other files than an approval would now go to. `isNow` asks the same of a diff. */
            fun moved(): AnswerResult.Lost? {
                if (card == null || decision !in ApprovalScope.APPROVING) return null
                val record = recordFor(entry)
                val places = record?.let(::placesOf).orEmpty()
                if (card.places == places && card.operations == operations(record, places)) return null
                host.notify(ApprovalEvent.Updated(fileCard(entry)))
                return AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
            }
            stale()?.let { return it }
            refused()?.let {
                if (it.reason == "noChangeDetails") host.notify(ApprovalEvent.Updated(fileCard(entry)))
                return it
            }
            moved()?.let { return it }
            if (decision in ApprovalScope.APPROVING) {
                val dirty = filesOf(entry).orEmpty().filter { buffers.isDirty(it.fsPath) }
                if (dirty.isNotEmpty()) {
                    val message = ApprovalText.saveOrRevertFirst(dirty[0].displayPath)
                    host.notify(ApprovalEvent.Updated(fileCard(entry)))
                    return AnswerResult.Lost("dirtyBuffer", dirty.map { it.displayPath }, message)
                }
            }
            // A buffer lookup may reenter the coordinator. Ask again for what is there now, before sending.
            (stale() ?: refused() ?: moved())?.let { return it }
            // Out of the pending set before the write: a second answer finds nothing and loses.
            pendingFiles.remove(k)
            // Before the write too: the bridge may refuse before this returns.
            if (decision in ApprovalScope.APPROVING) approved[k] = entry
            if (!host.sendResponse(entry.requestId, decision, seen(entry))) {
                approved.remove(k)
                pendingFiles[k] = entry
                host.notify(ApprovalEvent.Updated(fileCard(entry)))
                return AnswerResult.Lost("sendFailed")
            }
            spend(k)
            val source = if (diff == null) ApprovalSource.PANEL else ApprovalSource.DIFF
            event = ApprovalEvent.Resolved(entry.requestId, decision, source.name.lowercase())
            result = AnswerResult.Won(entry.requestId, decision, source)
        }
        host.notify(event)
        return result
    }

    /** Whether the request and the change list a diff was opened for are still the ones that wait, and its files the ones it showed. */
    private fun isNow(diff: DiffSource, entry: PendingApproval, request: PendingApproval): Boolean =
        entry === request && recordFor(entry) === diff.record && placesOf(diff.record) == diff.places

    /** What a diff shows of an item, and the request that waits for it. */
    inner class Preview internal constructor(val view: DiffView, record: FileChangeRecord, places: Places, val pending: PendingApproval?) {
        private val source = DiffSource(record, places, view)

        /** Whether the request this window was opened for still waits, unchanged: without that neither button does anything. */
        val waits: Boolean get() = synchronized(lock) {
            pending != null && pendingFiles[key(pending.requestId)].let { it != null && isNow(source, it, pending) }
        }

        /** Whether the diff's own Accept may be pressed now; what sends the answer asks the same again. */
        val acceptOffered: Boolean get() = synchronized(lock) {
            pending != null && waits && refusal(pending, "accept", source) == null
        }

        /** The title of a window: while the request waits, what happens to the file, and where to answer when it is not here. */
        fun title(file: FileView): String = if (pending == null) title(file.displayPath) else pointed(oneLine(file.operation.split("\n")))
        fun title(name: String): String = pointed(ApprovalScope.plainLine(name))

        private fun pointed(shown: String): String =
            if (pending == null || acceptOffered) shown else "$shown · ${Messages.text("diffNotWhole")}"

        /** The two lines of a move with a comma between them: the only one with a space after it that is not written out. */
        private fun oneLine(lines: List<String>): String =
            lines.singleOrNull() ?: lines.joinToString(", ") { it.replace(", ", "\\u{2c} ") }

        internal fun answer(decision: String): AnswerResult {
            val p = pending ?: return AnswerResult.Lost("alreadyResolved")
            return consumeFileChange(p, decision, source)
        }
    }

    /**
     * The diff toolbar's answer, bound to the request the window was opened for and to the change list it showed. A
     * request that was resolved or replaced, or a patch that changed since, loses: nothing is sent.
     */
    fun answerFromDiff(preview: Preview, decision: String): AnswerResult = preview.answer(decision)

    /** Answers the exact command card the user saw, in the panel only; only the four plain decisions are accepted. */
    fun answerCommand(card: PendingApproval, decision: String): AnswerResult {
        if (decision !in fileDecisions) return AnswerResult.Lost("invalidDecision")
        val event: ApprovalEvent
        synchronized(lock) {
            if (overloaded && decision in ApprovalScope.APPROVING) return AnswerResult.Lost("sessionLimit")
            val k = key(card.requestId)
            val entry = pendingCommands[k] ?: return AnswerResult.Lost("alreadyResolved")
            if (entry.key != card.key) {
                return AnswerResult.Lost("identityMismatch")
            }
            val now = commandCard(entry)
            if (card != now) return AnswerResult.Lost("staleCard", message = ApprovalText.STALE_CARD)
            refusal(entry, decision)?.let { return AnswerResult.Lost(it) }
            pendingCommands.remove(k)
            if (decision in ApprovalScope.APPROVING) approved[k] = entry
            if (!host.sendResponse(entry.requestId, decision, seen(entry))) {
                approved.remove(k)
                pendingCommands[k] = entry
                return AnswerResult.Lost("sendFailed")
            }
            spend(k)
            event = ApprovalEvent.Resolved(entry.requestId, decision, "panel")
        }
        host.notify(event)
        return AnswerResult.Won(card.requestId, decision, ApprovalSource.PANEL)
    }

    /** The server restarted: nothing it asked is still waiting. */
    fun reset() {
        val gone = synchronized(lock) {
            val all = pendingFiles.values + pendingCommands.values
            pendingFiles.clear(); pendingCommands.clear(); approved.clear(); items.clear(); threadCwd.clear()
            runningTurns.clear(); undoneTurns.clear(); applyingUndo = null
            commands.clear(); commandTexts.clear(); commandChars = 0L; commandsLost = false
            kinds.clear(); kindsLost = false; askedFor.clear(); lastThread = null; overloaded = false; storedChars = 0L
            all.map { ApprovalEvent.Resolved(it.requestId, null, "reset") }
        }
        gone.forEach(host::notify)
    }

    // ── the texts a diff shows ────────────────────────────────────────────────────────────────

    /** One file of a diff: the left and right text, or why only the diff text can be shown. */
    data class FileView(val displayPath: String, val fsPath: String, val left: String, val right: String, val operation: String)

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
    fun diffView(threadId: String, turnId: String, itemId: String): DiffView? = preview(threadId, turnId, itemId)?.view

    fun preview(threadId: String, turnId: String, itemId: String): Preview? {
        val (record, pending) = synchronized(lock) {
            if (overloaded) return null
            val record = items[ItemKey(threadId, turnId, itemId)] ?: return null
            val pending = pendingFiles.values.singleOrNull { it.key == record.key }
            record to pending
        }
        val places = placesOf(record)
        return viewOf(record, places)?.let { Preview(it, record, places, pending) }
    }

    private fun viewOf(record: FileChangeRecord, places: Places): DiffView? {
        if (places.values.any { it == null }) return null
        val applied = record.status == "completed"
        val views = ArrayList<FileView>()
        val fallback = ArrayList<Pair<String, String>>()
        for (c in record.changes) {
            // Once a move is applied, the file is at its target.
            val name = UnifiedDiff.moveTargetOf(c.kind)?.takeIf { applied } ?: c.path
            val file = places[name] ?: return null
            val disk = try { fs.readText(file.diskPath) } catch (_: java.io.IOException) {
                fallback.add(file.displayPath to c.diff)
                continue
            }
            val out = if (applied) UnifiedDiff.applyReverse(disk, c) else UnifiedDiff.applyForward(disk, c)
            when (out) {
                is PatchOutcome.Failed -> fallback.add(file.displayPath to c.diff)
                is PatchOutcome.Ok -> views.add(
                    if (applied) FileView(file.displayPath, file.fsPath, out.content, disk ?: "", operation(c, places))
                    else FileView(file.displayPath, file.fsPath, disk ?: "", out.content, operation(c, places)),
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
        if (threadId in runningTurns || applyingUndo != null) return@synchronized null
        items.values.lastOrNull {
            it.threadId == threadId && it.status == "completed" && it.changes.isNotEmpty() &&
                (threadId to it.turnId) !in undoneTurns
        }?.turnId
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
        fun read(file: ResolvedFile): String? =
            if (texts.containsKey(file.diskPath)) texts[file.diskPath] else fs.readText(file.diskPath)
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
                    // On a disk that ignores case, the old name of a case-only rename finds the renamed file itself.
                    val renamedInPlace = origin.fsPath.equals(current.fsPath, ignoreCase = true) &&
                        fs.realpath(origin.diskPath)?.let { it == fs.realpath(current.diskPath) } == true
                    if (move != null && origin.fsPath != current.fsPath && !renamedInPlace && read(origin) != null) {
                        skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoNameTaken"))); continue
                    }
                    read(current)
                } catch (_: java.io.IOException) {
                    skipped.add(UndoSkipped(origin.displayPath, Messages.text("undoUnreadable"))); continue
                }
                when (val out = UnifiedDiff.applyReverse(now, c)) {
                    is PatchOutcome.Failed -> skipped.add(UndoSkipped(origin.displayPath, out.reason))
                    is PatchOutcome.Ok -> {
                        val before: String? = if (c.kind == PatchKind.Add) null else out.content
                        steps.add(UndoStep(origin.displayPath, current.fsPath, origin.fsPath, current.diskPath, origin.diskPath, before, now))
                        texts[current.diskPath] = before
                        if (move != null) { texts[origin.diskPath] = before; texts[current.diskPath] = null }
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
        val key = t to turn
        synchronized(lock) {
            if (t in runningTurns || key in undoneTurns || applyingUndo != null) return null
            applyingUndo = key
        }
        try {
            val plan = planUndo(t, turn)
            val canApply = synchronized(lock) { applyingUndo === key && t !in runningTurns && !overloaded }
            if (!canApply && plan.steps.isNotEmpty()) return null
            val outcomes = if (plan.steps.isEmpty()) emptyList() else applier.apply(plan.steps)
            // A step the applier did not report counts as not done: nothing is claimed that was not confirmed.
            val applied = ArrayList<String>()
            val skipped = ArrayList(plan.skipped)
            for ((i, s) in plan.steps.withIndex()) {
                val o = outcomes.getOrNull(i)?.takeIf { it.displayPath == s.displayPath }
                if (o != null && o.done) applied.add(s.displayPath) else skipped.add(UndoSkipped(s.displayPath, o?.reason ?: Messages.text("undoNotApplied")))
            }
            val note = if (skipped.isNotEmpty()) ApprovalText.undoSkippedNote(skipped) else null
            val changed = applied.isNotEmpty() || outcomes.any { it.partial }
            if (changed) synchronized(lock) {
                if (applyingUndo === key) undoneTurns.add(key)
            }
            return UndoResult(applied, skipped, note, changed)
        } finally {
            synchronized(lock) {
                if (applyingUndo === key) applyingUndo = null
            }
        }
    }

    private companion object {
        /** No path, so nothing starts from it. */
        const val UNREADABLE_FOLDER = ""
        const val MAX_ITEMS = 65536
        const val MAX_REQUESTS = 65536
        const val MAX_COMMANDS = 65536
        const val MAX_COMMAND_TEXTS = 4096
        const val MAX_COMMAND_CHARS = 16L * 1024 * 1024
    }
}
