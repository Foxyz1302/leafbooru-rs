buildscript {
    repositories {
        google()
        mavenCentral()
    }
    dependencies {
        classpath("com.android.tools.build:gradle:9.1.0")
    }
}

tasks.register("clean", Delete::class) {
    delete(rootProject.layout.buildDirectory)
}

// Convenience tasks: cargo-ndk writes straight into the app's jniLibs.
// Rust builds are still run explicitly (and with CARGO_TARGET_DIR pointing
// outside the repo) so Gradle never decides where Rust artifacts go.

tasks.register<Exec>("buildRustRelease") {
    group = "rust"
    description = "Compile libleafbooru_android.so for arm64-v8a."
    workingDir = rootProject.projectDir.parentFile.parentFile
    environment("CARGO_TARGET_DIR", "/home/foxyz/opencode-probe-target")
    environment("ANDROID_NDK_HOME", "/opt/android-sdk/ndk/28.2.13676358")
    environment("PATH", "${System.getenv("HOME")}/.cargo/bin:${System.getenv("PATH")}")
    commandLine(
        "cargo", "ndk", "-t", "arm64-v8a", "-P", "26",
        "-o", "android/gradle/app/src/main/jniLibs",
        "build", "--release", "-p", "leafbooru-android"
    )
}

tasks.register("buildAll") {
    group = "rust"
    dependsOn("buildRustRelease")
    finalizedBy(":app:assembleDebug")
}
