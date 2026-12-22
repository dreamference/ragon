package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalKind
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalText
import ai.dreamference.ragon.ide.FAILED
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
    private val review = JButton("Review changes")
    private val undo = JButton("Undo turn's changes")
    private val input = JBTextArea(3, 32).apply { lineWrap = true }
    private val send = JButton("Send")
    private val composer = JPanel(BorderLayout()).apply {
        add(JBScrollPane(input), BorderLayout.CENTER)
        add(send, BorderLayout.EAST)
    }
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
        add(top, BorderLayout.NORTH)
        val center = JPanel(BorderLayout())
        center.add(approvalsBox, BorderLayout.NORTH)
        center.add(JBScrollPane(log), BorderLayout.CENTER)
        add(center, BorderLayout.CENTER)
        add(composer, BorderLayout.SOUTH)
        send.addActionListener {
            val text = input.text
            if (text.isBlank() || service.approvals == null) return@addActionListener
            send.isEnabled = false
            ApplicationManager.getApplication().executeOnPooledThread {
                val result = service.submit(text)
                ui {
                    send.isEnabled = service.approvals != null
                    if (result == null && input.text == text) input.text = ""
                    (result?.get(FAILED) as? String)?.let { log.append("$it\n") }
                }
            }
        }
        review.addActionListener {
            val coordinator = service.approvals ?: return@addActionListener
            if (!coordinator.reviewChanges()) JOptionPane.showMessageDialog(this, ApprovalText.NO_ACTIVE_THREAD)
        }
        undo.addActionListener {
            if (service.approvals == null) return@addActionListener
            val result = service.undoLastTurn()
            JOptionPane.showMessageDialog(
                this,
                when {
                    result == null -> ApprovalText.NO_TURN_TO_UNDO
                    else -> (if (result.applied.isNotEmpty()) "Undone: ${result.applied.joinToString()}. Edit > Undo reverts it.\n" else "") + (result.note ?: "")
                },
            )
        }
        restart.addActionListener { service.restart() }
        install.addActionListener { link?.let(BrowserUtil::browse) }
        service.addObserver(this)
        render(service.state)
    }

    fun dispose() = service.removeObserver(this)

    override fun stateChanged(state: RagonState) = ui { render(service.state) }

    override fun logLine(line: String) = ui { log.append(line + "\n") }

    override fun approvalsChanged(event: ApprovalEvent) = ui {
        if (service.approvals != null && event is ApprovalEvent.DirtyWarning) log.append(event.message + "\n")
        renderApprovals()
    }

    private fun renderApprovals() {
        approvalsBox.removeAll()
        service.approvals?.let { coordinator ->
            for (a in coordinator.pendingFileApprovals() + coordinator.pendingCommandApprovals()) {
                approvalsBox.add(card(coordinator, a))
            }
            coordinator.reviewableThread()?.let { thread ->
                for (record in coordinator.reviewableItems(thread)) {
                    val row = JPanel(FlowLayout(FlowLayout.LEFT))
                    row.add(JBLabel("Ragon changed " + record.changes.joinToString { it.path }))
                    val diff = JButton("Open diff")
                    diff.addActionListener { service.openDiff(coordinator, record.threadId, record.id) }
                    row.add(diff)
                    approvalsBox.add(row)
                }
            }
        }
        approvalsBox.revalidate(); approvalsBox.repaint()
    }

    /** One approval: what it asks, then Open diff (file changes), Accept and Decline. Accept is off while a file it touches has unsaved edits. */
    private fun card(coordinator: ApprovalCoordinator, a: PendingApproval): JPanel {
        val row = JPanel(BorderLayout())
        val details = JBTextArea(ApprovalText.cardLines(a).joinToString("\n")).apply {
            isEditable = false
            isOpaque = false
            lineWrap = true
            wrapStyleWord = true
        }
        row.add(details, BorderLayout.CENTER)
        val buttons = JPanel(FlowLayout(FlowLayout.LEFT))
        val accept = JButton("Accept").apply { isEnabled = !a.acceptDisabled }
        val decline = JButton("Decline")
        fun answer(d: String) {
            val refusal = service.answerApproval(coordinator, a, d)
            if (refusal != null) JOptionPane.showMessageDialog(this, refusal)
            renderApprovals()
        }
        accept.addActionListener { answer("accept") }
        decline.addActionListener { answer("decline") }
        if (a.kind == ApprovalKind.FILE_CHANGE) {
            val diff = JButton("Open diff")
            diff.addActionListener { service.openDiff(coordinator, a.threadId, a.itemId) }
            buttons.add(diff)
        }
        buttons.add(accept)
        buttons.add(decline)
        row.add(buttons, BorderLayout.SOUTH)
        return row
    }

    private fun ui(block: () -> Unit) {
        if (SwingUtilities.isEventDispatchThread()) block() else ApplicationManager.getApplication().invokeLater(block)
    }

    private fun render(state: RagonState) {
        val enabled = service.approvals != null
        review.isVisible = enabled
        undo.isVisible = enabled
        composer.isVisible = enabled
        approvalsBox.isVisible = enabled
        if (!enabled) input.text = ""
        send.isEnabled = enabled
        renderApprovals()
        help.text = ""
        install.isVisible = false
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
