rootProject.name = "ragon-jetbrains"

pluginManagement {
    repositories {
        gradlePluginPortal()
        mavenCentral()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.PREFER_PROJECT)
    repositories {
        mavenCentral()
        // The IntelliJ Platform Gradle Plugin adds the JetBrains repositories itself (in :plugin).
    }
}

// `core` has no IDE API: the policy filter, the binary finder, the child process and the handshake,
// tested with plain Kotlin tests (TestNG). `plugin` is the IntelliJ Platform part: the tool window and its settings.
include("core", "plugin")
