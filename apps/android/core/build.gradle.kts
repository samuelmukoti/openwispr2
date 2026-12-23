import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
  alias(libs.plugins.kotlin.jvm)
  alias(libs.plugins.kotlin.serialization)
}

// The build box has JDK 21/25 but no 17. Target 17 bytecode/API without a
// jvmToolchain(17), which would need toolchain auto-provisioning.
java {
  sourceCompatibility = JavaVersion.VERSION_17
  targetCompatibility = JavaVersion.VERSION_17
}

tasks.withType<JavaCompile>().configureEach {
  options.release.set(17)
}

kotlin {
  compilerOptions {
    jvmTarget.set(JvmTarget.JVM_17)
    freeCompilerArgs.add("-Xjdk-release=17")
  }
}

val sharedDir = rootProject.layout.projectDirectory.dir("../../shared")

sourceSets {
  main {
    resources {
      srcDir(sharedDir)
      include("cleanup-prompt.md", "filler-words.json", "models.json")
    }
  }
  test {
    resources {
      srcDir(sharedDir.dir("test-vectors"))
    }
  }
}

dependencies {
  implementation(libs.kotlinx.coroutines.core)
  implementation(libs.kotlinx.serialization.json)
  implementation(libs.okhttp)

  testImplementation(platform(libs.junit.bom))
  testImplementation(libs.junit.jupiter)
  testRuntimeOnly(libs.junit.platform.launcher)
  testImplementation(libs.kotlinx.coroutines.test)
  testImplementation(libs.okhttp.mockwebserver)
}

tasks.test {
  useJUnitPlatform()
}
