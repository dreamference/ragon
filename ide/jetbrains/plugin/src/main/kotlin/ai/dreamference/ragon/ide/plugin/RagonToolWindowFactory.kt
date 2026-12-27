package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.ApprovalCard
import ai.dreamference.ragon.ide.ApprovalEvent
import ai.dreamference.ragon.ide.ApprovalCoordinator
import ai.dreamference.ragon.ide.ApprovalText
import ai.dreamference.ragon.ide.ApprovalsPane
import ai.dreamference.ragon.ide.ChipRefresh
import ai.dreamference.ragon.ide.ContextChip
import ai.dreamference.ragon.ide.FAILED
import ai.dreamference.ragon.ide.Messages as M
import ai.dreamference.ragon.ide.RagonState
import ai.dreamference.ragon.ide.FoundVia
import ai.dreamference.ragon.ide.PanelHeader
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
 * and how, the install help when none was found, and the conversation. Pending file-change and command approvals show above the log; a file change opens in the IDE diff viewer.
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
    private val input = JBTextArea(3, 32).apply { lineWrap = true }
    private val send = JButton(M.text("send"))
    private val stop = JButton(M.text("stopTurn"))
    /** The editor-context chip (spec §4.1): on by default; off sends the plain text and reads nothing from the editor. */
    private val contextSwitch = JBCheckBox(M.text("editorContext"), service.composer.enabled)
    private val chip = ContextChip.newLabel()
    private val chipReader = ChipRefresh(
        look = { service.chipLook() },
        describe = { service.chipLine(it) },
        show = { chip.text = it },
        background = { task -> ApplicationManager.getApplication().executeOnPooledThread(Runnable { task() }) },
        ui = { task -> ApplicationManager.getApplication().invokeLater(Runnable { task() }) },
    )
    private val chipRefresh = Timer(2000) { if (isShowing) refreshChip() }
    private val composer = JPanel(BorderLayout()).apply {
        val context = JPanel(BorderLayout(8, 0))
        context.add(contextSwitch, BorderLayout.WEST)
        context.add(chip, BorderLayout.CENTER)
        add(context, BorderLayout.NORTH)
        add(JBScrollPane(input), BorderLayout.CENTER)
        add(JPanel().apply { add(send); add(stop) }, BorderLayout.EAST)
    }
    private val approvalsPane = ApprovalsPane(JBScrollPane(log)) { JBScrollPane(it) }

    init {
        install.isVisible = false
        add(PanelHeader(status, listOf(restart, review, undo, install), help), BorderLayout.NORTH)
        add(approvalsPane, BorderLayout.CENTER)
        add(composer, BorderLayout.SOUTH)
        send.addActionListener {
            val text = input.text
            if (text.isBlank() || service.approvals == null) return@addActionListener
            send.isEnabled = false
            // Read at the press, on the UI thread: the message carries what the user was looking at.
            val context = runCatching { service.editorContext() }.getOrElse {
                service.log(M.text("contextUnreadable"))
                null
            }
            service.logUser(text)
            ApplicationManager.getApplication().executeOnPooledThread {
                val result = service.submit(text, context)
                ui {
                    send.isEnabled = service.approvals != null
                    if (result == null && input.text == text) input.text = ""
                    (result?.get(FAILED) as? String)?.let(service::log)
                }
            }
        }
        stop.addActionListener {
            val turnId = service.runningTurnId ?: return@addActionListener
            ApplicationManager.getApplication().executeOnPooledThread { service.interruptTurn(turnId) }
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
                    else -> (if (result.applied.isNotEmpty()) M.text("undone", "files" to result.applied.joinToString()) + "\n" else "") + (result.note ?: "")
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
        chipReader.drop()
        service.removeObserver(this)
    }

    /** Shows what the next message would carry. */
    private fun refreshChip() {
        if (service.approvals == null) return
        if (contextSwitch.isSelected) chipReader.refresh()
        else {
            chipReader.drop()
            chip.text = ContextChip.OFF
        }
    }

    override fun stateChanged(state: RagonState) = ui { render(service.state) }

    override fun turnChanged() = ui { stop.isEnabled = service.runningTurnId != null }

    override fun logText(text: String) = ApplicationManager.getApplication().invokeLater { log.append(text) }

    override fun approvalsChanged(event: ApprovalEvent) = ui {
        if (service.approvals != null && event is ApprovalEvent.DirtyWarning) service.log(event.message)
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
                    row.add(JBLabel(M.text("ragonChanged", "files" to record.changes.joinToString { it.path })))
                    val diff = JButton(M.text("openDiff"))
                    diff.addActionListener { service.openDiff(coordinator, record.threadId, record.turnId, record.id) }
                    row.add(diff)
                    rows.add(row)
                }
            }
        }
        approvalsPane.showRows(rows)
    }

    private fun card(coordinator: ApprovalCoordinator, a: PendingApproval) = ApprovalCard(
        a, ::JBTextArea, { JBScrollPane(it) },
        onDiff = { service.openDiff(coordinator, a.threadId, a.turnId, a.itemId) },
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
        stop.isEnabled = service.runningTurnId != null
        refreshChip()
        renderApprovals()
        help.text = ""
        install.isVisible = false
        status.text = when (state) {
            RagonState.Idle -> M.text("notStarted")
            is RagonState.MissingBinary -> {
                help.text = M.text("installIt", "command" to state.help.command)
                link = state.help.link
                install.isVisible = true
                state.help.message
            }
            is RagonState.Starting -> M.text("starting", "path" to state.found.path, "via" to via(state.found.via))
            is RagonState.Ready -> M.text("connected", "path" to state.found.path, "via" to via(state.found.via), "server" to state.server)
            is RagonState.Failed -> M.text("notConnected", "reason" to state.reason)
        }
    }

    private fun via(via: FoundVia) = when (via) {
        FoundVia.SETTING -> M.text("viaSetting")
        FoundVia.PATH -> M.text("viaPath")
        FoundVia.INSTALL -> M.text("viaInstall")
    }
}
