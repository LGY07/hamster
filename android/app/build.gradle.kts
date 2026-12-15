import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

val nativeAbis = providers.gradleProperty("androidAbis").orElse("arm64-v8a")
    .get().split(',').map(String::trim)
val targets = mapOf(
    "arm64-v8a" to Pair("aarch64-linux-android", "aarch64-linux-android26"),
    "armeabi-v7a" to Pair("armv7-linux-androideabi", "armv7a-linux-androideabi26"),
    "x86_64" to Pair("x86_64-linux-android", "x86_64-linux-android26"),
    "x86" to Pair("i686-linux-android", "i686-linux-android26"),
)
require(nativeAbis.isNotEmpty() && nativeAbis.all(targets::containsKey)) { "Invalid androidAbis" }
val sdkPath = providers.environmentVariable("ANDROID_HOME").orNull
    ?: providers.environmentVariable("ANDROID_SDK_ROOT").orNull
    ?: rootProject.file("local.properties").takeIf { it.exists() }?.inputStream()?.use {
        Properties().apply { load(it) }.getProperty("sdk.dir")
    }
val ndkVersionUsed = "30.0.16248370"
val rustOutput = rootProject.layout.buildDirectory.dir("rust-target")
val jniOutput = layout.buildDirectory.dir("generated/rustJniLibs")
val host = when {
    System.getProperty("os.name").startsWith("Windows") -> "windows-x86_64"
    System.getProperty("os.name").startsWith("Mac") -> "darwin-x86_64"
    else -> "linux-x86_64"
}
val windows = host.startsWith("windows")

val signingPath = providers.environmentVariable("ANDROID_KEYSTORE_PATH").orNull

android {
    namespace = "moe.rosmontis.hamster"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }
    ndkVersion = ndkVersionUsed
    defaultConfig {
        applicationId = "moe.rosmontis.hamster"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += nativeAbis }
    }
    if (signingPath != null) {
        signingConfigs {
            create("distribution") {
                storeFile = file(signingPath)
                storePassword = providers.environmentVariable("ANDROID_KEYSTORE_PASSWORD").get()
                keyAlias = providers.environmentVariable("ANDROID_KEY_ALIAS").get()
                keyPassword = providers.environmentVariable("ANDROID_KEY_PASSWORD").get()
                enableV1Signing = true
                enableV2Signing = true
                enableV3Signing = true
            }
        }
        buildTypes {
            getByName("debug") { signingConfig = signingConfigs.getByName("distribution") }
            getByName("release") { signingConfig = signingConfigs.getByName("distribution") }
        }
    }
    buildFeatures { compose = true; buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    // Normalize Windows junction paths for Kotlin incremental compilation.
    sourceSets["main"].java.directories.clear()
    sourceSets["main"].java.directories += file("src/main/java").canonicalPath
    sourceSets["main"].kotlin.directories += rootProject.file("../crates/hamster-input/android/src/main/java").canonicalPath
    sourceSets["main"].jniLibs.directories += jniOutput.get().asFile.absolutePath
    packaging { jniLibs { useLegacyPackaging = false } }
}

val nativeTasks = nativeAbis.map { abi ->
    val (target, clangTarget) = targets.getValue(abi)
    tasks.register<Exec>("buildRust${abi.replace("-", "_")}") {
        group = "build"
        description = "Build hamster JNI for $abi"
        val workspace = rootProject.projectDir.parentFile
        workingDir(workspace)
        listOf("rat-core", "rat-gcc", "rat-session", "rat-backend").forEach { name ->
            inputs.files(fileTree(workspace.resolve("crates/$name")) { exclude("target/**") })
        }
        inputs.files(fileTree(workspace.resolve("crates/hamster-input")) { exclude("target/**") })
        inputs.files(fileTree(rootProject.file("native")) { exclude("target/**") })
        inputs.files(workspace.resolve("Cargo.toml"), workspace.resolve("Cargo.lock"))
        outputs.file(jniOutput.map { it.file("$abi/libhamster_android.so") })
        doFirst {
            val sdk = requireNotNull(sdkPath) { "Set ANDROID_HOME or local.properties sdk.dir" }
            val ndk = file(sdk).resolve("ndk/$ndkVersionUsed")
            val clang = ndk.resolve("toolchains/llvm/prebuilt/$host/bin/clang${if (windows) ".exe" else ""}")
            require(clang.exists()) { "Install NDK $ndkVersionUsed: missing $clang" }
            environment("ANDROID_NDK_HOME", ndk.absolutePath)
            environment("ANDROID_PLATFORM", "android-26")
            environment("ANDROID_STL", "c++_static")
            environment("CARGO_TARGET_${target.uppercase().replace('-', '_')}_LINKER", clang.absolutePath)
            environment("CARGO_ENCODED_RUSTFLAGS", listOf("-Clink-arg=--target=$clangTarget", "-Clink-arg=-Wl,-z,max-page-size=16384").joinToString("\u001f"))
        }
        commandLine("cargo", "build", "--locked", "--release", "-p", "hamster-android-native",
            "--target", target, "--target-dir", rustOutput.get().asFile.absolutePath)
        doLast {
            copy {
                from(rustOutput.get().file("$target/release/libhamster_android.so"))
                into(jniOutput.get().dir(abi))
            }
        }
    }
}
tasks.named("preBuild") { dependsOn(nativeTasks) }

dependencies {
    implementation(platform("androidx.compose:compose-bom:2026.12.00"))
    implementation("androidx.activity:activity-compose:1.13.0")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.11.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.11.1")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")
}
