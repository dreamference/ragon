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

// The policy is the file `ragon web` enforces, copied at build time and never kept as a second copy in the tree.
val policyResource = tasks.register<Copy>("policyResource") {
    from(repoRoot.file("ragon-rs/web/policy.json"))
    rename { "ragon-policy.json" }
    into(layout.buildDirectory.dir("generated/policy"))
}
sourceSets.main { resources.srcDir(policyResource.map { it.destinationDir }) }

tasks.test {
    useTestNG()
    jvmArgs("-Duser.language=en", "-Duser.country=US")
    systemProperty("ragon.repo", repoRoot.asFile.canonicalPath)
    testLogging { events("failed"); exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL }
}
