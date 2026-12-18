// Hearth Kid, Phase 7 spike: does background location (proximity alerts, a 15-minute job)
// and usage access work on this phone? No dependencies: framework APIs only, so it also
// runs on phones without Google Play services (GrapheneOS).
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.hearth.kid"
    compileSdk = 36
    defaultConfig {
        applicationId = "org.hearth.kid.spike"
        minSdk = 31
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.1-spike"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

kotlin {
    compilerOptions { jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17 }
}
