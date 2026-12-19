// Hearth Kid: the child's phone (Phase 7). Kotlin with framework APIs only (no dependencies,
// no Google Play services, so it runs on GrapheneOS); the crypto and relay client are the
// Rust core in ../rust, built by ../build-rust.sh before every build.
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.hearth.kid"
    compileSdk = 36
    defaultConfig {
        applicationId = "org.hearth.kid"
        minSdk = 31
        targetSdk = 36
        versionCode = 1
        versionName = "0.3.0-dev"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions { jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17 }
}

val buildRust by tasks.registering(Exec::class) {
    workingDir = rootDir
    commandLine("./build-rust.sh")
}
tasks.named("preBuild") { dependsOn(buildRust) }
