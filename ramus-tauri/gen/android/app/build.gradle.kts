import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// tauri-cli writes tauri.properties only when tauri.conf.json sets `version`.
// The app inherits its version from the workspace Cargo.toml instead, so read
// `[workspace.package] version` from there and derive the version code with
// tauri-cli's formula (major * 1_000_000 + minor * 1_000 + patch).
val workspaceVersion: String? = rootProject.projectDir.resolve("../../../Cargo.toml")
    .takeIf { it.exists() }
    ?.readLines()
    ?.dropWhile { it.trim() != "[workspace.package]" }
    ?.drop(1)
    ?.takeWhile { !it.trim().startsWith("[") }
    ?.firstNotNullOfOrNull { Regex("""^\s*version\s*=\s*"([^"]+)"""").find(it)?.groupValues?.get(1) }
val workspaceVersionCode: Int? = workspaceVersion
    ?.substringBefore('-')
    ?.split('.')
    ?.mapNotNull { it.toIntOrNull() }
    ?.takeIf { it.size == 3 }
    ?.let { (major, minor, patch) -> major * 1_000_000 + minor * 1_000 + patch }

android {
    compileSdk = 36
    namespace = "com.ramus.app"
    signingConfigs {
        create("release") {
            val props = Properties().apply {
                val f = file("signing.properties")
                if (f.exists()) f.inputStream().use { load(it) }
            }
            storeFile = file(props.getProperty("storeFile", "release.keystore"))
            storePassword = props.getProperty("storePassword", "ramusdev")
            keyAlias = props.getProperty("keyAlias", "ramus")
            keyPassword = props.getProperty("keyPassword", "ramusdev")
        }
    }
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "com.ramus.app"
        // Bumped from 24 to 26 alongside the libmpv migration —
        // dev.jdtech.mpv:libmpv 1.0.0 requires API 26 (Android 8.0 Oreo).
        minSdk = 26
        targetSdk = 36
        versionCode = tauriProperties.getProperty("tauri.android.versionCode")?.toInt()
            ?: workspaceVersionCode
            ?: 1
        versionName = tauriProperties.getProperty("tauri.android.versionName")
            ?: workspaceVersion
            ?: "1.0"
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            signingConfig = signingConfigs.getByName("release")
            isMinifyEnabled = true
            proguardFiles(
                *fileTree(".") { include("**/*.pro") }
                    .plus(getDefaultProguardFile("proguard-android-optimize.txt"))
                    .toList().toTypedArray()
            )
        }
    }
    kotlinOptions {
        jvmTarget = "1.8"
    }
    buildFeatures {
        buildConfig = true
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = "tauri.build.gradle.kts")