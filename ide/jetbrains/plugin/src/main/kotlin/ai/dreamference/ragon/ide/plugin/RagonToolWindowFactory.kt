package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalSource
import ai.dreamference.ragon.ide.RagonState
import ai.dreamference.ragon.ide.FoundVia
import ai.dreamference.ragon.ide.PendingApproval
import com.intellij.ide.BrowserUtil
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.project.DumbAware
import com.intellij.openapi.project.Project
import com.intellij.openapi.wm.ToolWindow
import com.intellij.openapi.wm.ToolWindowFactory
import com.intellij.ui.components.JBLabel
import com.intellij.ui.components.JBScrollPane
import com.intellij.ui.components.JBTextArea
import com.intellij.ui.content.ContentFactory
import java.awt.BorderLayout
import java.awt.FlowLayout
import com.intellij.ui.components.JBCheckBox
import com.intellij.ui.components.JBTextField
import javax.swing.BoxLayout
import javax.swing.JButton
import javax.swing.JOptionPane
import javax.swing.JPanel
import javax.swing.SwingUtilities

/**
 * The Ragon tool window. The skeleton shows what the connection is doing: which `ragon` it found
 * and how, the install help when none was found, and the child's messages. Pending file-change and command approvals show above the log; a file change opens in the IDE diff viewer.
 */
class RagonToolWindowFactory : ToolWindowFactory, DumbAware {
    override fun createToolWindowContent(project: Project, toolWindow: ToolWindow) {
        val service = project.getService(RagonProjectService::class.java)
        val panel = RagonPanel(service)
        val content = ContentFactory.getInstance().createContent(panel, "", false)
        toolWindow.contentManager.addContent(content)
        content.setDisposer { panel.dispose() }
        service.ensureStarted()
    }
}

class RagonPanel(private val service: RagonProjectService) : JPanel(BorderLayout()), RagonProjectService.Observer {
    private val status = JBLabel()
    private val help = JBLabel()
    private val install = JButton("Open the release page")
    private val log = JBTextArea().apply { isEditable = false; lineWrap = true }
    private val restart = JButton("Restart")
    private var link: String? = null
    private val input = JBTextField()
    private val send = JButton("Send")
    /** The editor-context chip (spec §4.1): on by default; off sends the plain text and reads nothing from the editor. */
    private val contextChip = JBCheckBox("Editor context", service.composer.enabled)

    private val chipText = ai.dreamference.ragon.ide.ContextChip.newLabel()
    private val refresh = javax.swing.Timer(2000) { refreshChip() }
    private var readingChip = false
    private val review = JButton("Review changes")
    private val undo = JButton("Undo turn's changes")
    private val approvalsBox = JPanel().apply { layout = BoxLayout(this, BoxLayout.Y_AXIS) }

    init {
        val top = JPanel(BorderLayout())
        val line = JPanel(FlowLayout(FlowLayout.LEFT))
        line.add(status)
        line.add(restart)
        line.add(review)
        line.add(undo)
        install.isVisible = false
        line.add(install)
        top.add(line, BorderLayout.NORTH)
        top.add(help, BorderLayout.CENTER)
        top.add(chipText, BorderLayout.SOUTH)
        add(top, BorderLayout.NORTH)
        val composer = JPanel(BorderLayout())
        composer.add(contextChip, BorderLayout.WEST)
        composer.add(input, BorderLayout.CENTER)
        composer.add(send, BorderLayout.EAST)
        add(composer, BorderLayout.SOUTH)
        contextChip.addActionListener { service.composer.enabled = contextChip.isSelected; refreshChip() }
        val submit = {
            val text = input.text
            if (text.isNotBlank()) {
                input.text = ""
                ApplicationManager.getApplication().executeOnPooledThread {
                    service.submit(text)?.let { refusal -> ui { log.append("not sent: " + ai.dreamference.ragon.ide.Json.stringify(refusal) + "\n") } }
                }
            }
        }
        send.addActionListener { submit() }
        input.addActionListener { submit() }
        val center = JPanel(BorderLayout())
        center.add(approvalsBox, BorderLayout.NORTH)
        center.add(JBScrollPane(log), BorderLayout.CENTER)
        add(center, BorderLayout.CENTER)
        review.addActionListener {
            if (!service.approvals.reviewChanges()) JOptionPane.showMessageDialog(this, ai.dreamference.ragon.ide.ApprovalText.NO_ACTIVE_THREAD)
        }
        undo.addActionListener {
            val result = service.undoLastTurn()
            JOptionPane.showMessageDialog(
                this,
                when {
                    result == null -> ai.dreamference.ragon.ide.ApprovalText.NO_TURN_TO_UNDO
                    else -> (if (result.applied.isNotEmpty()) "Undone: ${result.applied.joinToString()}. Edit > Undo reverts it.\n" else "") + (result.note ?: "")
                },
            )
        }
        restart.addActionListener { service.restart() }
        install.addActionListener { link?.let(BrowserUtil::browse) }
        service.addObserver(this)
        render(service.state)
        refresh.start()
        refreshChip()
    }

    private fun refreshChip() {
        if (!contextChip.isSelected) { chipText.text = "off: messages go as plain text"; return }
        if (readingChip) return
        readingChip = true
        ApplicationManager.getApplication().executeOnPooledThread {
            val chip = runCatching { service.chip() }.getOrNull()
            ui {
                readingChip = false
                if (refresh.isRunning && contextChip.isSelected && chip?.enabled == true) chipText.text = chip.text
            }
        }
    }

    fun dispose() {
        refresh.stop()
        service.removeObserver(this)
    }

    override fun stateChanged(state: RagonState) = ui { render(state) }

    override fun logLine(line: String) = ui { log.append(line + "\n") }

    override fun approvalsChanged(event: ApprovalEvent) = ui {
        if (event is ApprovalEvent.DirtyWarning) log.append(event.message + "\n")
        renderApprovals()
    }

    private fun renderApprovals() {
        approvalsBox.removeAll()
        for (a in service.approvals.pendingFileApprovals() + service.approvals.pendingCommandApprovals()) approvalsBox.add(card(a))
        // Applied edits stay reviewable: one row per completed item, newest first, each opening its diff or raw patch.
        service.approvals.reviewableThread()?.let { t ->
            for (r in service.approvals.reviewableItems(t)) {
                val row = JPanel(FlowLayout(FlowLayout.LEFT))
                row.add(JBLabel("Ragon changed " + r.changes.joinToString { it.path }))
                JButton("Open diff").also { b -> b.addActionListener { service.openDiff(r.threadId, r.id) }; row.add(b) }
                approvalsBox.add(row)
            }
        }
        approvalsBox.revalidate(); approvalsBox.repaint()
    }

    /** One approval: what it asks, then Open diff (file changes), Accept and Decline. Accept is off while a file it touches has unsaved edits. */
    private fun card(a: PendingApproval): JPanel {
        val row = JPanel(FlowLayout(FlowLayout.LEFT))
        val file = a.command == null
        row.add(JBLabel(if (file) "Ragon wants to change " + a.files.joinToString().ifEmpty { "files" } else "Ragon wants to run ${a.command} in ${a.cwd}"))
        a.dirtyMessage?.let { row.add(JBLabel(it)) }
        val accept = JButton("Accept").apply { isEnabled = !a.acceptDisabled }
        val decline = JButton("Decline")
        fun answer(d: String) {
            val refusal = if (file) service.answerFileChange(a, d, ApprovalSource.PANEL) else service.answerCommand(a, d)
            if (refusal != null) JOptionPane.showMessageDialog(this, refusal)
            renderApprovals()
        }
        accept.addActionListener { answer("accept") }
        decline.addActionListener { answer("decline") }
        if (file) JButton("Open diff").also { b -> b.addActionListener { service.openDiff(a.threadId, a.itemId) }; row.add(b) }
        row.add(accept); row.add(decline)
        return row
    }

    private fun ui(block: () -> Unit) {
        if (SwingUtilities.isEventDispatchThread()) block() else ApplicationManager.getApplication().invokeLater(block)
    }

    private fun render(state: RagonState) {
        help.text = ""
        install.isVisible = false
        val ready = state is RagonState.Ready
        send.isEnabled = ready
        input.isEnabled = ready
        status.text = when (state) {
            RagonState.Idle -> "Ragon is not started"
            is RagonState.MissingBinary -> {
                help.text = "<html>${state.help.message}.<br>Install it with <code>${state.help.command}</code> from the release.</html>"
                link = state.help.link
                install.isVisible = true
                state.help.message
            }
            is RagonState.Starting -> "Starting ${state.found.path} (${via(state.found.via)})"
            is RagonState.Ready -> "Connected to ${state.found.path} (${via(state.found.via)}): ${state.server}"
            is RagonState.Failed -> "Not connected: ${state.reason}"
        }
    }

    private fun via(via: FoundVia) = when (via) {
        FoundVia.SETTING -> "from the setting"
        FoundVia.PATH -> "on the PATH"
        FoundVia.INSTALL -> "in the installer's folder"
    }
}
