package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCard
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalText
import ai.dreamference.ragon.ide.ApprovalsPane
import ai.dreamference.ragon.ide.ContextChip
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
import com.intellij.ui.components.JBCheckBox
import com.intellij.ui.components.JBLabel
import com.intellij.ui.components.JBScrollPane
import com.intellij.ui.components.JBTextArea
import com.intellij.ui.content.ContentFactory
import java.awt.BorderLayout
import java.awt.FlowLayout
import javax.swing.JButton
import javax.swing.JComponent
import javax.swing.JOptionPane
import javax.swing.JPanel
import javax.swing.SwingUtilities
import javax.swing.Timer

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
    /** The editor-context chip (spec §4.1): on by default; off sends the plain text and reads nothing from the editor. */
    private val contextSwitch = JBCheckBox("Editor context", service.composer.enabled)
    private val chip = ContextChip.newLabel()
    private val chipRefresh = Timer(2000) { if (isShowing) refreshChip() }
    private val composer = JPanel(BorderLayout()).apply {
        val context = JPanel(BorderLayout(8, 0))
        context.add(contextSwitch, BorderLayout.WEST)
        context.add(chip, BorderLayout.CENTER)
        add(context, BorderLayout.NORTH)
        add(JBScrollPane(input), BorderLayout.CENTER)
        add(send, BorderLayout.EAST)
    }
    private val approvalsPane = ApprovalsPane(JBScrollPane(log)) { JBScrollPane(it) }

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
        add(approvalsPane, BorderLayout.CENTER)
        add(composer, BorderLayout.SOUTH)
        send.addActionListener {
            val text = input.text
            if (text.isBlank() || service.approvals == null) return@addActionListener
            send.isEnabled = false
            // Read at the press, on the UI thread: the message carries what the user was looking at.
            val context = runCatching { service.editorContext() }.getOrElse {
                log.append("The editor context could not be read; the message goes without it.\n")
                null
            }
            ApplicationManager.getApplication().executeOnPooledThread {
                val result = service.submit(text, context)
                ui {
                    send.isEnabled = service.approvals != null
                    if (result == null && input.text == text) input.text = ""
                    (result?.get(FAILED) as? String)?.let { log.append("$it\n") }
                }
            }
        }
        contextSwitch.addActionListener {
            service.composer.enabled = contextSwitch.isSelected
            refreshChip()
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
        chipRefresh.start()
    }

    fun dispose() {
        chipRefresh.stop()
        service.removeObserver(this)
    }

    /** Shows what the next message would carry. */
    private fun refreshChip() {
        if (service.approvals == null) return
        chip.text = if (!contextSwitch.isSelected) ContextChip.OFF
        else ContextChip.describe(runCatching { service.editorContext() }.getOrNull())
    }

    override fun stateChanged(state: RagonState) = ui { render(service.state) }

    override fun logLine(line: String) = ui { log.append(line + "\n") }

    override fun approvalsChanged(event: ApprovalEvent) = ui {
        if (service.approvals != null && event is ApprovalEvent.DirtyWarning) log.append(event.message + "\n")
        renderApprovals()
    }

    private fun renderApprovals() {
        val rows = ArrayList<JComponent>()
        service.approvals?.let { coordinator ->
            for (a in coordinator.pendingFileApprovals() + coordinator.pendingCommandApprovals()) {
                rows.add(card(coordinator, a))
            }
            coordinator.reviewableThread()?.let { thread ->
                for (record in coordinator.reviewableItems(thread)) {
                    val row = JPanel(FlowLayout(FlowLayout.LEFT))
                    row.add(JBLabel("Ragon changed " + record.changes.joinToString { it.path }))
                    val diff = JButton("Open diff")
                    diff.addActionListener { service.openDiff(coordinator, record.threadId, record.id) }
                    row.add(diff)
                    rows.add(row)
                }
            }
        }
        approvalsPane.showRows(rows)
    }

    private fun card(coordinator: ApprovalCoordinator, a: PendingApproval) = ApprovalCard(
        a, JBTextArea(), { JBScrollPane(it) },
        onDiff = { service.openDiff(coordinator, a.threadId, a.itemId) },
        onAnswer = { decision ->
            service.answerApproval(coordinator, a, decision)?.let { JOptionPane.showMessageDialog(this, it) }
            renderApprovals()
        },
    )

    private fun ui(block: () -> Unit) {
        if (SwingUtilities.isEventDispatchThread()) block() else ApplicationManager.getApplication().invokeLater(block)
    }

    private fun render(state: RagonState) {
        val enabled = service.approvals != null
        review.isVisible = enabled
        undo.isVisible = enabled
        composer.isVisible = enabled
        if (!enabled) input.text = ""
        send.isEnabled = enabled
        refreshChip()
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
