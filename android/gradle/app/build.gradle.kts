plugins {
    id("com.android.application")
}

android {
    namespace = "dev.foxyz.leafbooru"
    compileSdk = 36

    defaultConfig {
        applicationId = "dev.foxyz.leafbooru"
        minSdk = 26          // Vulkan 1.0 is mandatory from API 26+
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.0"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
        debug {
            isDebuggable = true
            isJniDebuggable = true
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    // The Rust library is compiled by cargo-ndk and dropped straight into
    // jniLibs; there is no CMake/ndk-build step.
    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    packaging {
        jniLibs {
            keepDebugSymbols += listOf("*/arm64-v8a/libleafbooru_android.so")
        }
    }

    lint {
        abortOnError = false
    }
}

dependencies {
}
