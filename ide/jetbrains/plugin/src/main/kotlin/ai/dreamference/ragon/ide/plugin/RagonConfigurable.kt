package ai.dreamference.ragon.ide.plugin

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
            row("Ragon executable:") {
                textField()
                    .columns(COLUMNS_LARGE)
                    .bindText(settings::executable)
                    .comment("An absolute path. Leave empty to use ragon from the PATH or the installer's folder.")
            }
        }
    }
}
