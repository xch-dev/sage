import java.util.Properties
import java.io.FileInputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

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

android {
    compileSdk = 36
    namespace = "com.rigidnetwork.sage"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "com.rigidnetwork.sage"
        minSdk = 24
        targetSdk = 36
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        create("release") {
            val keystorePropertiesFile = rootProject.file("keystore.properties")
            val keystoreProperties = Properties()
            if (keystorePropertiesFile.exists()) {
                keystoreProperties.load(FileInputStream(keystorePropertiesFile))
            }

            val keyAliasProp = keystoreProperties["keyAlias"] as? String
            val passwordProp = keystoreProperties["password"] as? String
            val storeFileProp = keystoreProperties["storeFile"] as? String

            if (keyAliasProp != null && passwordProp != null && storeFileProp != null) {
                keyAlias = keyAliasProp
                keyPassword = passwordProp
                storeFile = file(storeFileProp)
                storePassword = passwordProp
            }
        }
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

// Google Play rejects 64-bit libraries whose LOAD segments aren't aligned to 16 KB pages, so fail the
// build instead. This includes libraries that come from dependencies.
// https://developer.android.com/guide/practices/page-sizes
fun check16KbAlignment(library: File) {
    val elf = ByteBuffer.wrap(library.readBytes()).order(ByteOrder.LITTLE_ENDIAN)
    val headers = elf.getLong(32).toInt()
    val headerSize = elf.getShort(54).toInt()

    for (index in 0 until elf.getShort(56).toInt()) {
        val header = headers + index * headerSize
        val isLoad = elf.getInt(header) == 1
        val alignment = elf.getLong(header + 48)

        if (isLoad && alignment % 16384 != 0L) {
            throw GradleException("$library is aligned to $alignment bytes, but needs 16384")
        }
    }
}

tasks.matching { it.name.matches(Regex("merge.*ReleaseNativeLibs")) }.configureEach {
    doLast {
        outputs.files.asFileTree
            .matching { include("**/arm64-v8a/*.so", "**/x86_64/*.so") }
            .forEach { check16KbAlignment(it) }
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.6.1")
    implementation("androidx.appcompat:appcompat:1.6.1")
    implementation("com.google.android.material:material:1.8.0")
    implementation("androidx.activity:activity-ktx:1.9.3")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = "tauri.build.gradle.kts")
