package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.RagonState
import ai.dreamference.ragon.ide.FoundVia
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
import javax.swing.JButton
import javax.swing.JPanel
import javax.swing.SwingUtilities

/**
 * The Ragon tool window. The skeleton shows what the connection is doing: which `ragon` it found
 * and how, the install help when none was found, and the child's messages. The chat panel comes with IX4c.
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

    init {
        val top = JPanel(BorderLayout())
        val line = JPanel(FlowLayout(FlowLayout.LEFT))
        line.add(status)
        line.add(restart)
        install.isVisible = false
        line.add(install)
        top.add(line, BorderLayout.NORTH)
        top.add(help, BorderLayout.CENTER)
        top.add(chipText, BorderLayout.SOUTH)
        add(top, BorderLayout.NORTH)
        add(JBScrollPane(log), BorderLayout.CENTER)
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
