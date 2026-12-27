package ai.dreamference.ragon.ide

import org.testng.annotations.Test
import kotlin.test.assertEquals

/** The approval card, the context chip and the composer in a German IDE: run in a JVM of that language. */
class PanelLanguageTest {
    @Test(groups = ["germanMessages"])
    fun theApprovalCardIsGerman() {
        val file = PendingApproval(ApprovalKind.FILE_CHANGE, 1, "t", "u", "i", reason = "R", files = listOf("a.txt"),
            operations = listOf(FileUpdateChange("a.txt", PatchKind.Update("b.txt"), "")).map { change -> ApprovalText.operation(change) { it } },
            grantRoot = "/g")
        assertEquals(
            listOf("Ragon möchte Dateien ändern", "Verschieben von: a.txt", "Verschieben nach: b.txt", "Grund: R", "Schreibzugriff gewähren auf: /g"),
            cardLines(file),
        )
        val command = PendingApproval(ApprovalKind.COMMAND, 1, "t", "u", "i", reason = null, command = "ls {cwd}", cwd = "/w")
        assertEquals(listOf("Ragon bittet um Freigabe eines Befehls", "\u27e6ls {cwd}\u27e7", "Arbeitsordner: /w"), cardLines(command))
        val network = command.copy(networkHost = "h:443", networkProtocol = "https", cwd = null)
        assertEquals(
            listOf("Ragon bittet um Netzwerkzugriff auf h:443 (https)", "Befehl:", "\u27e6ls {cwd}\u27e7"), cardLines(network),
        )
        val card = ApprovalCard(file) {}
        assertEquals(listOf("Annehmen", "Ablehnen"), listOf(card.accept.text, card.decline.text))
        assertEquals("Scrolle, um den Rest zu lesen", card.more.text)
    }

    @Test(groups = ["germanMessages"])
    fun theContextChipIsGerman() {
        val lines = Range(Position(0, 0), Position(2, 1))
        val file = FileDescriptor("a.kt", "a.kt")
        assertEquals("a.kt · Ausgewählte Zeilen: 3 · Offene Tabs: 1", ContextChip.describe(IdeContext(ActiveFile(file, lines, "x"), listOf(file))))
        assertEquals("Kein Editor-Kontext", ContextChip.describe(null))
    }
}
