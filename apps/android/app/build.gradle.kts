// The OpenWispr dictation keyboard (IME) and its companion Activity.
// Kotlin is compiled by AGP 9's built-in Kotlin support (no kotlin-android
// plugin); the Compose compiler comes from the Kotlin Compose plugin.

plugins {
  alias(libs.plugins.android.application)
  alias(libs.plugins.kotlin.compose)
}

android {
  namespace = "dev.openwispr"
  compileSdk = libs.versions.android.compileSdk.get().toInt()

  defaultConfig {
    applicationId = "dev.openwispr"
    minSdk = libs.versions.android.minSdk.get().toInt()
    targetSdk = libs.versions.android.targetSdk.get().toInt()
    versionCode = 1
    versionName = "0.1.0"
  }

  buildTypes {
    release {
      isMinifyEnabled = false
    }
  }

  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
  }

  buildFeatures {
    compose = true
  }

  testOptions {
    unitTests.all { it.useJUnitPlatform() }
  }
}

dependencies {
  implementation(project(":core"))
  implementation(project(":whisper"))
  implementation(libs.kotlinx.coroutines.android)
  // History lines and the model manifest (JsonObject only; no serialization plugin).
  implementation(libs.kotlinx.serialization.json)
  // Model downloads and the :core cloud clients.
  implementation(libs.okhttp)
  implementation(libs.androidx.datastore.preferences)

  implementation(platform(libs.androidx.compose.bom))
  implementation(libs.androidx.compose.ui)
  implementation(libs.androidx.compose.material3)
  implementation(libs.androidx.compose.ui.tooling.preview)
  implementation(libs.androidx.activity.compose)
  implementation(libs.androidx.lifecycle.runtime.compose)
  debugImplementation(libs.androidx.compose.ui.tooling)

  testImplementation(platform(libs.junit.bom))
  testImplementation(libs.junit.jupiter)
  testRuntimeOnly(libs.junit.platform.launcher)
  testImplementation(libs.kotlinx.coroutines.test)
  testImplementation(libs.okhttp.mockwebserver)
}
