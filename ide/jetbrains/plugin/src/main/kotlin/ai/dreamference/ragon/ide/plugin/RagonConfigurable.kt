package ai.dreamference.ragon.ide.plugin

import ai.dreamference.ragon.ide.Messages as M
import com.intellij.openapi.options.BoundConfigurable
import com.intellij.openapi.ui.DialogPanel
import com.intellij.ui.dsl.builder.COLUMNS_LARGE
import com.intellij.ui.dsl.builder.bindText
import com.intellij.ui.dsl.builder.columns
import com.intellij.ui.dsl.builder.panel

/** Settings | Tools | Ragon. */
class RagonConfigurable : BoundConfigurable("Ragon") {
    override fun createPanel(): DialogPanel {
        val settings = RagonSettings.getInstance()
        return panel {
            row(M.text("settingsExecutable")) {
                textField()
                    .columns(COLUMNS_LARGE)
                    .bindText(settings::executable)
                    .comment(M.text("settingsExecutableHelp"))
            }
        }
    }
}
