// whisper.cpp (third_party/whisper.cpp submodule) through NDK/CMake/JNI.
// Based on whisper.cpp examples/whisper.android/lib/build.gradle. Kotlin is
// compiled by AGP 9's built-in Kotlin support (no kotlin-android plugin).

plugins {
  alias(libs.plugins.android.library)
}

val whisperCppDir = rootProject.layout.projectDirectory.dir("../../third_party/whisper.cpp").asFile

android {
  namespace = "dev.openwispr.whisper"
  compileSdk = libs.versions.android.compileSdk.get().toInt()
  ndkVersion = libs.versions.ndk.get()

  defaultConfig {
    minSdk = libs.versions.android.minSdk.get().toInt()

    ndk {
      // arm64-v8a/armeabi-v7a also get a CPU variant (see CMakeLists.txt).
      // x86_64 is for emulators.
      abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64")
    }
    externalNativeBuild {
      cmake {
        arguments += "-DWHISPER_LIB_DIR=${whisperCppDir.absolutePath}"
      }
    }
  }

  // CMakeLists.txt compiles whisper.cpp and ggml with -O3 in every build type.
  buildTypes {
    release {
      isMinifyEnabled = false
    }
  }

  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
  }

  externalNativeBuild {
    cmake {
      path = file("src/main/jni/whisper/CMakeLists.txt")
      version = libs.versions.cmake.get()
    }
  }
}

dependencies {
  // WhisperContext implements :core's Transcriber, so :core is part of the API.
  // OkHttp (used only by :core's cloud clients) is excluded: its Android
  // artifact (okhttp-android 5.5.x) demands compileSdk >= 37, and this module
  // never makes HTTP calls. Consumers that need it (:app) declare it themselves.
  api(project(":core")) {
    exclude(group = "com.squareup.okhttp3")
  }
  implementation(libs.kotlinx.coroutines.core)
}
