package ai.dreamference.ragon.ide.plugin

import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.components.BaseState
import com.intellij.openapi.components.SimplePersistentStateComponent
import com.intellij.openapi.components.State
import com.intellij.openapi.components.Storage

/** The one setting of the skeleton: `ragon.executable`, the absolute path of the `ragon` to run (empty: find it). */
@State(name = "RagonSettings", storages = [Storage("ragon.xml")])
class RagonSettings : SimplePersistentStateComponent<RagonSettings.State>(State()) {
    class State : BaseState() {
        var executable by string("")
    }

    var executable: String
        get() = state.executable.orEmpty()
        set(value) { state.executable = value.trim() }

    companion object {
        fun getInstance(): RagonSettings = ApplicationManager.getApplication().getService(RagonSettings::class.java)
    }
}
