package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** The card shows every field of a request: the fields are read from the protocol's generated types. */
class ApprovalScopeTest {
    private val command = "item/commandExecution/requestApproval"
    private val fileChange = "item/fileChange/requestApproval"

    private fun fieldsOf(type: String): Set<String> {
        val file = File(System.getProperty("ragon.repo"), "desktop/ui/src/protocol/v2/$type.ts")
        val text = file.readText().replace(Regex("/\\*[\\s\\S]*?\\*/"), "").replace(Regex("(?m)^\\s*//.*$"), "")
        val body = Regex("export type $type = \\{([\\s\\S]*)\\};").find(text)!!.groupValues[1]
        return Regex("(\\w+)\\??:").findAll(body).map { it.groupValues[1] }.toSet()
    }

    private class Rig {
        val sent = ArrayList<Pair<Any, Any>>()
        val c = ApprovalCoordinator(
            object : ApprovalHost {
                override fun sendResponse(id: Any, decision: Any, seen: Map<String, Any?>): Boolean = sent.add(id to decision)
                override fun requestServer(method: String, params: Map<String, Any?>) = Unit
            },
            object : BufferState { override fun isDirty(fsPath: String) = false },
            { listOf(whole("/work/p")) },
            object : FileSystemReader {
                override fun readText(path: String): String? = "a\nb\n"
                override fun realpath(path: String): String? = path
                override fun isSymlink(path: String) = false
            },
        )
        // The server says where a thread works when it starts.
        init { c.handleServerMessage(mapOf("method" to "thread/started", "params" to mapOf("thread" to mapOf("id" to "th", "cwd" to whole("/work/p"))))) }

        fun ask(method: String, extra: Map<String, Any?>): PendingApproval {
            val ids = mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1", "startedAtMs" to 1)
            val base = if (method.startsWith("item/fileChange")) {
                val change = mapOf("path" to "f.txt", "kind" to mapOf("type" to "update"), "diff" to "@@ -1,2 +1,2 @@\n a\n-b\n+B\n")
                c.handleServerMessage(mapOf("method" to "item/started", "params" to ids + ("item" to
                    mapOf("type" to "fileChange", "id" to "i1", "status" to "inProgress", "changes" to listOf(change)))))
                ids
            } else ids + ("command" to "ls")
            c.handleServerMessage(mapOf("id" to 7, "method" to method, "params" to base + extra))
            return (c.pendingCommandApprovals() + c.pendingFileApprovals()).single()
        }

        fun accept(card: PendingApproval): AnswerResult =
            if (card.kind == ApprovalKind.COMMAND) c.answerCommand(card, "accept")
            else c.answerFileChange(card, "accept")
    }

    private fun shown(card: PendingApproval) = cardLines(card).joinToString("\n")

    private val profile = mapOf(
        "network" to mapOf("enabled" to true),
        "fileSystem" to mapOf(
            "read" to listOf("/seen/read"), "write" to listOf("/seen/write"), "globScanMaxDepth" to 37,
            "entries" to listOf(
                mapOf("path" to mapOf("type" to "glob_pattern", "pattern" to "/seen/**/*.env"), "access" to "deny"),
                mapOf("path" to mapOf("type" to "special", "value" to mapOf("kind" to "slash_tmp")), "access" to "write"),
            ),
        ),
    )

    /** For each field a card must show: a value of it, and what the card then says. */
    private val samples: Map<String, Map<String, Pair<Any, String>>> = mapOf(
        command to mapOf(
            "kind" to ("writeStdin" to "already running"),
            "environmentId" to ("seen-env" to "seen-env"),
            "reason" to ("seen-reason" to "seen-reason"),
            "networkApprovalContext" to (mapOf("host" to "seen.example", "protocol" to "https") to "seen.example (https)"),
            "command" to ("seen-command" to "seen-command"),
            "cwd" to ("/seen/cwd" to "/seen/cwd"),
            "additionalPermissions" to (profile to "/seen/write"),
        ),
        fileChange to mapOf("reason" to ("seen-reason" to "seen-reason"), "grantRoot" to ("/seen/root" to "/seen/root")),
    )

    /**
     * The fields that ask for nothing, written out here and not read from the code under test: a field that
     * leaves this card has to leave this list too. `availableDecisions` is not one: ApprovalAnswerTest holds Accept to it.
     */
    private val askNothing = mapOf(
        command to setOf(
            "threadId", "turnId", "itemId", "startedAtMs", "approvalId",
            "commandActions", "proposedExecpolicyAmendment", "proposedNetworkPolicyAmendments",
        ),
        fileChange to setOf("threadId", "turnId", "itemId", "startedAtMs"),
    )

    /** A value of each of them, as the server sends it. */
    private val silent: Map<String, Map<String, Any>> = mapOf(
        command to mapOf(
            "threadId" to "th", "turnId" to "t1", "itemId" to "i1", "startedAtMs" to 2, "approvalId" to "seen-approval",
            "commandActions" to listOf(mapOf("type" to "listFiles", "command" to "ls", "path" to null)),
            "proposedExecpolicyAmendment" to listOf("ls"),
            "proposedNetworkPolicyAmendments" to listOf(mapOf("host" to "h.example", "action" to "allow")),
        ),
        fileChange to mapOf("threadId" to "th", "turnId" to "t1", "itemId" to "i1", "startedAtMs" to 2),
    )

    @Test fun everyFieldOfTheProtocolIsOnTheCard() {
        val wrong = ArrayList<String>()
        for ((method, type) in mapOf(
            command to "CommandExecutionRequestApprovalParams", fileChange to "FileChangeRequestApprovalParams",
        )) {
            assertEquals(emptySet(), askNothing.getValue(method) - fieldsOf(type), "$type: a field the protocol does not have")
            val asking = fieldsOf(type) - askNothing.getValue(method) - "availableDecisions"
            assertEquals(asking, samples.getValue(method).keys, "$type: a field the card is not known to show")
            assertEquals(asking, ApprovalScope.WORDED.getValue(method), type)
            for ((field, sample) in samples.getValue(method)) {
                val (value, words) = sample
                val card = Rig().ask(method, mapOf(field to value))
                if (words !in shown(card) || card.scope.unshown.isNotEmpty() || card.acceptDisabled) wrong.add("$type.$field: ${shown(card)}")
            }
            // A field that asks for nothing adds no line and stops nothing.
            assertEquals(askNothing.getValue(method), silent.getValue(method).keys, type)
            for ((field, value) in silent.getValue(method)) {
                val card = Rig().ask(method, mapOf(field to value))
                if (shown(card) != shown(Rig().ask(method, emptyMap())) || card.acceptDisabled) wrong.add("$type.$field: ${shown(card)}")
            }
        }
        assertEquals(emptyList(), wrong)
    }

    @Test fun everyPartOfAPermissionRequestIsInWords() {
        assertEquals(profile.keys, fieldsOf("AdditionalPermissionProfile"))
        assertEquals((profile.getValue("network") as Map<*, *>).keys, fieldsOf("AdditionalNetworkPermissions") as Set<*>)
        assertEquals((profile.getValue("fileSystem") as Map<*, *>).keys, fieldsOf("AdditionalFileSystemPermissions") as Set<*>)
        assertEquals(setOf("path", "access"), fieldsOf("FileSystemSandboxEntry"))
        assertEquals(setOf("host", "protocol"), fieldsOf("NetworkApprovalContext"))
        val card = Rig().ask(command, mapOf("additionalPermissions" to profile))
        assertEquals(
            listOf(
                "Ragon requests command approval", "\u27e6ls\u27e7", "Network access: on, to any host", "May read: /seen/read",
                "May write: /seen/write", "/tmp", "May not open: /seen/**/*.env (pattern)", "Patterns reach: 37 folders deep",
            ),
            cardLines(card),
        )
        assertEquals(emptyList(), card.scope.unshown)
    }

    @Test fun anUnknownFieldIsShownAndTheRequestIsNotAccepted() {
        for (method in listOf(command, fileChange)) {
            val rig = Rig()
            val card = rig.ask(method, mapOf("newGrant" to mapOf("all" to true)))
            assertTrue("Other field newGrant: {\"all\":true}" in shown(card), shown(card))
            assertTrue("cannot be accepted here: newGrant" in shown(card), shown(card))
            assertTrue(card.acceptDisabled)
            assertEquals("unshown", (rig.accept(card) as AnswerResult.Lost).reason)
            assertTrue(rig.sent.isEmpty())
            val declined = if (method == command) rig.c.answerCommand(card, "decline")
                else rig.c.answerFileChange(card, "decline")
            assertTrue(declined is AnswerResult.Won)
        }
    }

    @Test fun aValueThatCannotBePutIntoWordsIsShownRawAndCutWithAMark() {
        val card = Rig().ask(command, mapOf("additionalPermissions" to mapOf("fileSystem" to mapOf("entries" to listOf(
            mapOf("path" to mapOf("type" to "new_kind", "at" to "x".repeat(2000)), "access" to "write"),
        )))))
        val line = cardLines(card).single { it.startsWith("Other field additionalPermissions.fileSystem.entries: ") }
        assertTrue(line.endsWith("… (cut)") && line.length < 600, line)
        assertTrue(card.acceptDisabled)
    }

    @Test fun unseenCharactersAreWrittenOut() {
        val card = Rig().ask(command, mapOf("command" to "ls\u202e", "cwd" to "/a\nReason: fine"))
        assertEquals(listOf("Ragon requests command approval", "\u27e6ls\\u{202e}\u27e7", "Working directory: /a\\nReason: fine"), cardLines(card))
    }

    @Test fun aRequestThatDoesNotSayWhatWouldRunIsNotAccepted() {
        val card = Rig().ask(command, mapOf("command" to null))
        assertTrue(card.acceptDisabled)
    }
}
