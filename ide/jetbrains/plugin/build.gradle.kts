import org.jetbrains.intellij.platform.gradle.TestFrameworkType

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
        testFramework(TestFrameworkType.Platform)
    }
    testImplementation(kotlin("test-testng"))
    // The IDE's test framework loads it; no test is written with it, and nothing of it is in the plugin.
    testRuntimeOnly("junit:junit:4.13.2")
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
    // The marketplace upload and signing belong to IX4d.
    buildSearchableOptions = false
}

tasks.test {
    useTestNG()
    jvmArgs("-Duser.language=en", "-Duser.country=US")
    testLogging { events("failed"); exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL }
}
