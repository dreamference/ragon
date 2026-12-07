package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Messages as M
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalSource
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
    private val install = JButton(M.text("openReleasePage"))
    private val log = JBTextArea().apply { isEditable = false; lineWrap = true }
    private val restart = JButton(M.text("restart"))
    private var link: String? = null
    private val review = JButton(M.text("reviewChanges"))
    private val undo = JButton(M.text("undoTurn"))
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
        review.addActionListener {
            if (!service.approvals.reviewChanges()) JOptionPane.showMessageDialog(this, ai.dreamference.ragon.ide.ApprovalText.NO_ACTIVE_THREAD)
        }
        undo.addActionListener {
            val result = service.undoLastTurn()
            JOptionPane.showMessageDialog(
                this,
                when {
                    result == null -> ai.dreamference.ragon.ide.ApprovalText.NO_TURN_TO_UNDO
                    else -> (if (result.applied.isNotEmpty()) M.text("undone", "files" to result.applied.joinToString()) + "\n" else "") + (result.note ?: "")
                },
            )
        }
        restart.addActionListener { service.restart() }
        install.addActionListener { link?.let(BrowserUtil::browse) }
        service.addObserver(this)
        render(service.state)
    }

    fun dispose() = service.removeObserver(this)

    override fun stateChanged(state: RagonState) = ui { render(state) }

    override fun logLine(line: String) = ui { log.append(line + "\n") }

    override fun approvalsChanged(event: ApprovalEvent) = ui {
        if (event is ApprovalEvent.DirtyWarning) log.append(event.message + "\n")
        renderApprovals()
    }

    private fun renderApprovals() {
        approvalsBox.removeAll()
        for (a in service.approvals.pendingFileApprovals() + service.approvals.pendingCommandApprovals()) approvalsBox.add(card(a))
        approvalsBox.revalidate(); approvalsBox.repaint()
    }

    /** One approval: what it asks, then Open diff (file changes), Accept and Decline. Accept is off while a file it touches has unsaved edits. */
    private fun card(a: PendingApproval): JPanel {
        val row = JPanel(FlowLayout(FlowLayout.LEFT))
        val file = a.command == null
        row.add(JBLabel(if (file) (if (a.files.isEmpty()) M.text("wantsChangeFiles") else M.text("wantsChange", "files" to a.files.joinToString())) else M.text("wantsRun", "command" to "${a.command}", "cwd" to "${a.cwd}")))
        a.dirtyMessage?.let { row.add(JBLabel(it)) }
        val accept = JButton(M.text("accept")).apply { isEnabled = !a.acceptDisabled }
        val decline = JButton(M.text("decline"))
        fun answer(d: String) {
            val refusal = if (file) service.answerFileChange(a, d, ApprovalSource.PANEL) else service.answerCommand(a, d)
            if (refusal != null) JOptionPane.showMessageDialog(this, refusal)
            renderApprovals()
        }
        accept.addActionListener { answer("accept") }
        decline.addActionListener { answer("decline") }
        if (file) JButton(M.text("openDiff")).also { b -> b.addActionListener { service.openDiff(a.threadId, a.itemId) }; row.add(b) }
        row.add(accept); row.add(decline)
        return row
    }

    private fun ui(block: () -> Unit) {
        if (SwingUtilities.isEventDispatchThread()) block() else ApplicationManager.getApplication().invokeLater(block)
    }

    private fun render(state: RagonState) {
        help.text = ""
        install.isVisible = false
        status.text = when (state) {
            RagonState.Idle -> M.text("notStarted")
            is RagonState.MissingBinary -> {
                help.text = "<html>${state.help.message}.<br>${M.text("installIt", "command" to "<code>${state.help.command}</code>")}</html>"
                link = state.help.link
                install.isVisible = true
                state.help.message
            }
            is RagonState.Starting -> M.text("starting", "path" to state.found.path, "via" to via(state.found.via))
            is RagonState.Ready -> M.text("connected", "path" to state.found.path, "via" to via(state.found.via), "server" to "${state.server}")
            is RagonState.Failed -> M.text("notConnected", "reason" to "${state.reason}")
        }
    }

    private fun via(via: FoundVia) = when (via) {
        FoundVia.SETTING -> M.text("viaSetting")
        FoundVia.PATH -> M.text("viaPath")
        FoundVia.INSTALL -> M.text("viaInstall")
    }
}
