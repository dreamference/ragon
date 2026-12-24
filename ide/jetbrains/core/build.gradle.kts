plugins {
    kotlin("jvm")
}

group = "ai.dreamference.ragon"
version = providers.gradleProperty("pluginVersion").get()

kotlin {
    jvmToolchain(21)
}

dependencies {
    // No runtime dependency: JSON is read by the core's own small parser, so nothing clashes with what an IDE bundles.
    // The IDE's own Kotlin standard library is used at run time (gradle.properties turns the default off), so it is compile-only here.
    compileOnly(kotlin("stdlib"))
    testImplementation(kotlin("stdlib"))
    testImplementation(kotlin("test-testng"))
}

val repoRoot = layout.projectDirectory.dir("../../..")

// The same strings in a JVM of another language, the way an IDE in that language reads them.
val germanMessagesTest = tasks.register<Test>("germanMessagesTest") {
    testClassesDirs = sourceSets.test.get().output.classesDirs
    classpath = sourceSets.test.get().runtimeClasspath
    useTestNG { includeGroups("germanMessages") }
    jvmArgs("-Duser.language=de", "-Duser.country=DE")
}

tasks.test {
    dependsOn(germanMessagesTest)
    useTestNG { excludeGroups("germanMessages") }
    jvmArgs("-Duser.language=en", "-Duser.country=US")
}

tasks.withType<Test>().configureEach {
    systemProperty("java.awt.headless", "true")   // the approval card is laid out without a display
    systemProperty("ragon.repo", repoRoot.asFile.canonicalPath)
    testLogging { events("failed"); exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL }
}
