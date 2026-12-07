package ai.dreamference.ragon.ide

import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import kotlin.test.fail

class PolicyVectorsTest {
    private val cases: List<Map<String, Any?>> by lazy {
        val file = File(repoRoot(), "ragon-rs/web/vectors/outgoing.json")
        @Suppress("UNCHECKED_CAST")
        (Json.asObject(Json.parse(file.readText()))!!["cases"] as List<Map<String, Any?>>)
    }

    @Test fun theSharedPolicyParses() {
        val policy = Policy.DEFAULT
        assertTrue("thread/start" in policy.allowedRequests)
        assertTrue("thread/shellCommand" in policy.airgappedRefusedRequests)
        assertEquals(setOf("ask", "chat"), policy.scratchPrompts)
    }

    @Test fun theSharedPolicyHoldsTheNumbersTheSpecNames() {
        val policy = Policy.DEFAULT
        assertEquals(74, policy.allowedRequests.size)
        assertTrue("fs/writeFile" !in policy.allowedRequests)
        assertTrue("account/login/start" !in policy.allowedRequests)
        assertEquals(setOf("plugin/install", "marketplace/add", "marketplace/upgrade", "thread/shellCommand"), policy.airgappedRefusedRequests)
    }

    @Test fun everyCaseOfTheAccountVectorsHoldsAndNoRefusalRepeatsAValue() {
        val file = File(repoRoot(), "ragon-rs/web/vectors/account.json")
        @Suppress("UNCHECKED_CAST")
        val accountCases = Json.asObject(Json.parse(file.readText()))!!["cases"] as List<Map<String, Any?>>
        assertTrue(accountCases.size >= 20)
        val filter = PolicyFilter()
        for (case in accountCases) {
            val name = case["name"] as String
            val answer = filter.account(case["message"])
            if (case["accept"] == true) {
                assertEquals(AccountAnswer.Accept(Json.asObject(case["message"])!!), answer, name)
                continue
            }
            val refused = answer as? AccountAnswer.Refuse ?: fail("$name: accepted")
            val carried = Json.asObject(case["message"]) ?: emptyMap()
            for (key in listOf("username", "password", "confirm")) {
                val value = carried[key]
                if (value is String && value.isNotEmpty()) assertFalse((refused.refusal[FAILED] as String).contains(value), "$name: the refusal names $key")
            }
        }
    }

    @Test fun thePackagedPolicyIsTheFileRagonWebEnforces() {
        val packaged = Json.parse(Policy::class.java.getResourceAsStream("/ragon-policy.json")!!.reader().readText())
        val source = Json.parse(File(repoRoot(), "ragon-rs/web/policy.json").readText())
        assertEquals(source, packaged)
    }

    @Test fun everyConformanceCaseOfTheSharedVectorsHolds() {
        assertTrue(cases.size >= 141, "the vector file shrank to ${cases.size} cases")
        var made = 0
        for (case in cases) {
            val name = case["name"] as String
            val airgapped = (case["airgapped"] as String?) ?: "off"
            assertTrue(airgapped == "off" || airgapped == "on", name)
            @Suppress("UNCHECKED_CAST")
            val checkouts = (case["repoCheckouts"] as Map<String, Boolean>?) ?: emptyMap()
            @Suppress("UNCHECKED_CAST")
            val threads = (case["repoThreads"] as Map<String, String>?) ?: emptyMap()
            val fullAccess = ((case["repoFullAccess"] as List<*>?) ?: emptyList<Any>()).map { it as String }.toSet()
            val bridge = case["bridge"] == true
            val ws = Json.asObject(case["workspaceSandbox"])
            val workspace = WorkspaceSandbox(
                networkAccess = ws?.get("networkAccess") as Boolean? ?: false,
                writableRoots = (ws?.get("writableRoots") as List<*>?)?.map { it as String } ?: emptyList(),
                excludeTmpdirEnvVar = ws?.get("excludeTmpdirEnvVar") as Boolean? ?: false,
                excludeSlashTmp = ws?.get("excludeSlashTmp") as Boolean? ?: false,
            )
            val stub = object : PromptSource {
                override fun composed(name: String) = "PROMPT:$name"
                override fun newScratchFolder() = "SCRATCH/${++made}"
                override fun scratchFolderOf(threadId: String) = if (threadId.startsWith("ask-") || threadId.startsWith("chat-")) "ASK/$threadId" else null
                override fun airgappedOn(threadId: String?) = airgapped == "on"
                override fun repoCheckout(cwd: String) = checkouts[cwd]
                override fun repoThreadCwd(threadId: String) = threads[threadId]
                override fun repoThreadFullAccess(threadId: String) = threadId in fullAccess
                override fun isBridge() = bridge
                override fun workspaceSandbox(threadId: String) = workspace
                override fun workFolder(cwd: String) = cwd.startsWith("WORK/")
            }
            val pending = ((case["pending"] as List<*>?) ?: emptyList<Any>()).map { it as String }.toMutableSet()
            if (case["accept"] == true) {
                val out = try {
                    Vetting.vetOutgoing(case["message"], pending, stub)
                } catch (e: Refused) {
                    fail("$name: refused: ${e.message}")
                }
                if (case.containsKey("out")) assertEquals(case["out"], out, name)
            } else {
                assertFailsWith<Refused>(name) { Vetting.vetOutgoing(case["message"], pending, stub) }
            }
            (case["pendingAfter"] as List<*>?)?.let { assertEquals(it.map { x -> x as String }.sorted(), pending.sorted(), name) }
        }
    }
}
