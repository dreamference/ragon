import org.jetbrains.intellij.platform.gradle.tasks.SignPluginTask
import org.jetbrains.intellij.platform.gradle.tasks.VerifyPluginSignatureTask

plugins {
    kotlin("jvm")
    id("org.jetbrains.intellij.platform")
}

group = "ai.dreamference.ragon"
version = providers.gradleProperty("pluginVersion").get()

kotlin {
    jvmToolchain(21)
}

repositories {
    mavenCentral()
    intellijPlatform { defaultRepositories() }
}

dependencies {
    implementation(project(":core"))
    intellijPlatform {
        // IntelliJ IDEA 2025.3 is the last build of the separate Community edition; the plugin runs in every IDE of the family that is 2025.3 or newer.
        intellijIdea("2025.3")
    }
}

intellijPlatform {
    pluginConfiguration {
        id = "ai.dreamference.ragon"
        name = "Ragon"
        version = providers.gradleProperty("pluginVersion")
        ideaVersion {
            sinceBuild = "253"
            // No upper bound: a newer IDE is tried, not refused.
            untilBuild = provider { null }
        }
        vendor {
            name = "dreamference"
            url = "https://github.com/dreamference/ragon"
        }
    }
    // The plugin has no settings of its own that the searchable-options index needs, and building it starts an IDE.
    buildSearchableOptions = false

    // Signing: the three secrets come from the environment (the release workflow's secrets) and are never
    // in a file. Without them `signPlugin` is skipped and the zip stays unsigned (a dry run, a local build).
    signing {
        certificateChain = providers.environmentVariable("JETBRAINS_CERTIFICATE_CHAIN")
        privateKey = providers.environmentVariable("JETBRAINS_PRIVATE_KEY")
        password = providers.environmentVariable("JETBRAINS_PRIVATE_KEY_PASSWORD")
    }
}

// The marketplace upload is `scripts/jetbrains_package.py publish` (a dry run unless --upload), not the Gradle
// `publishPlugin` task: one script is what the unit tests, the workflow and an owner's laptop all run.
val signArchive = tasks.named<SignPluginTask>("signPlugin") {
    onlyIf {
        listOf(certificateChain, privateKey, password).all { !it.orNull.isNullOrBlank() }
    }
    if (providers.gradleProperty("releaseSigning").isPresent) {
        archiveFile.set(rootProject.layout.projectDirectory.file("../../release-input/plugin.zip"))
    }
}

tasks.named<VerifyPluginSignatureTask>("verifyPluginSignature") {
    inputArchiveFile.set(signArchive.flatMap { it.signedArchiveFile })
}
