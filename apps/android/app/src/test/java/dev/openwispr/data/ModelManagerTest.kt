package dev.openwispr.data

import dev.openwispr.core.Settings
import java.io.File
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.flow.take
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.runBlocking
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import okio.Buffer
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertArrayEquals
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows
import org.junit.jupiter.api.io.TempDir

/**
 * Download, hash and rename logic against MockWebServer and a temp dir.
 * Mirrors the tests in `crates/openwispr-core/src/models.rs`.
 */
class ModelManagerTest {
  private lateinit var server: MockWebServer
  private val client = OkHttpClient()

  @TempDir
  lateinit var dir: File

  @BeforeEach
  fun setUp() {
    server = MockWebServer()
    server.start()
  }

  @AfterEach
  fun tearDown() {
    server.close()
  }

  private fun payload(len: Int): ByteArray = ByteArray(len) { (it * 31 % 251).toByte() }

  private fun serve(body: ByteArray, throttle: Boolean = false) {
    val builder = MockResponse.Builder().code(200).body(Buffer().write(body))
    if (throttle) builder.throttleBody(16 * 1024, 20, TimeUnit.MILLISECONDS)
    server.enqueue(builder.build())
  }

  private fun info(body: ByteArray, sha256: String = sha256Hex(body)) = ModelInfo(
    id = "test",
    file = "ggml-test.bin",
    url = server.url("/models/test.bin").toString(),
    sizeBytes = body.size.toLong(),
    sha256 = sha256,
    languages = listOf("en"),
    recommendedFor = listOf(ModelManifest.PLATFORM_ANDROID),
  )

  private fun manager(info: ModelInfo) = ModelManager(dir, client, models = listOf(info))

  // --- download ------------------------------------------------------------

  @Test
  fun hashMatchInstallsModel() = runBlocking {
    val body = payload(4096)
    serve(body)
    val info = info(body)
    val manager = manager(info)
    assertFalse(manager.isInstalled("test"))

    val states = manager.download("test").toList()

    val installed = states.last() as DownloadState.Installed
    assertEquals(File(dir, "ggml-test.bin"), installed.file)
    assertArrayEquals(body, installed.file.readBytes())
    assertTrue(manager.isInstalled("test"))
    assertFalse(info.partFileIn(dir).exists())
    assertEquals("/models/test.bin", server.takeRequest().url.encodedPath)
  }

  @Test
  fun uppercaseManifestHashIsAccepted() = runBlocking {
    val body = payload(100)
    serve(body)
    val info = info(body, sha256Hex(body).uppercase())

    downloadModel(client, info, dir) { _, _ -> }
    assertTrue(info.isInstalledIn(dir))
  }

  @Test
  fun hashMismatchDeletesThePartFileAndThrowsChecksum() = runBlocking {
    val body = payload(4096)
    serve(body)
    val wrong = sha256Hex("something else".encodeToByteArray())
    val info = info(body, wrong)

    val error = assertThrows<ModelException.Checksum> {
      runBlocking { manager(info).download("test").toList() }
    }
    assertEquals("test", error.id)
    assertEquals(wrong, error.expected)
    assertEquals(sha256Hex(body), error.actual)
    assertFalse(info.partFileIn(dir).exists())
    assertFalse(info.fileIn(dir).exists())
    assertEquals(0, dir.listFiles()!!.size)
  }

  @Test
  fun progressIsMonotonicAndReachesTotal() = runBlocking {
    val body = payload(512 * 1024)
    serve(body)
    val info = info(body)

    val progress = manager(info).download("test").toList().filterIsInstance<DownloadState.Progress>()

    val len = body.size.toLong()
    assertTrue(progress.size >= 2, "expected several progress updates")
    assertEquals(DownloadState.Progress(0, len), progress.first())
    assertEquals(DownloadState.Progress(len, len), progress.last())
    progress.zipWithNext().forEach { (a, b) -> assertTrue(b.downloaded >= a.downloaded, "went backwards: $a -> $b") }
    assertTrue(progress.all { it.total == len && it.downloaded <= it.total })
    assertEquals(1f, progress.last().fraction)
  }

  @Test
  fun httpErrorIsTypedAndLeavesNoFiles() = runBlocking {
    server.enqueue(MockResponse.Builder().code(404).build())
    val info = info(payload(10))

    val error = assertThrows<ModelException.Http> {
      runBlocking { manager(info).download("test").toList() }
    }
    assertEquals(404, error.status)
    assertFalse(info.partFileIn(dir).exists())
    assertFalse(info.fileIn(dir).exists())
  }

  @Test
  fun cancelledDownloadDeletesThePartFile() = runBlocking {
    val body = payload(256 * 1024)
    serve(body, throttle = true)
    val info = info(body)
    val manager = manager(info)

    // Stop after the initial progress and the first chunk.
    val states = manager.download("test").take(2).toList()

    assertEquals(2, states.size)
    assertFalse(info.partFileIn(dir).exists())
    assertFalse(info.isInstalledIn(dir))
    assertFalse(manager.isDownloading("test"))
  }

  @Test
  fun unknownModelIsRejected() = runBlocking {
    val manager = manager(info(payload(1)))
    assertThrows<ModelException.UnknownModel> { runBlocking { manager.download("nope").toList() } }
    assertThrows<ModelException.UnknownModel> { manager.delete("nope") }
    assertFalse(manager.isInstalled("nope"))
    assertEquals(File(dir, "ggml-nope.bin"), manager.fileFor("nope"))
  }

  // --- hash/rename step ----------------------------------------------------

  @Test
  fun installVerifiedRenamesOverAnExistingFile() {
    val body = payload(64)
    val info = info(body)
    val part = info.partFileIn(dir).apply { writeBytes(body) }
    info.fileIn(dir).writeBytes(byteArrayOf(1, 2, 3))

    val dest = installVerified(info, part, info.fileIn(dir), sha256Hex(body))

    assertArrayEquals(body, dest.readBytes())
    assertFalse(part.exists())
  }

  @Test
  fun installVerifiedMismatchKeepsTheOldModel() {
    val body = payload(64)
    val info = info(body)
    val part = info.partFileIn(dir).apply { writeBytes(byteArrayOf(9)) }
    val old = info.fileIn(dir).apply { writeBytes(body) }

    assertThrows<ModelException.Checksum> { installVerified(info, part, old, sha256Hex(byteArrayOf(9))) }

    assertFalse(part.exists())
    assertArrayEquals(body, old.readBytes())
  }

  @Test
  fun sha256MatchesAKnownVector() {
    assertEquals(
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
      sha256Hex("abc".encodeToByteArray()),
    )
  }

  // --- install checks ------------------------------------------------------

  @Test
  fun sizeMismatchIsNotInstalledAndDeleteRemovesFiles() {
    val info = info("hello".encodeToByteArray())
    info.fileIn(dir).writeText("hell")
    assertFalse(info.isInstalledIn(dir))
    info.fileIn(dir).writeText("hello")
    assertTrue(info.isInstalledIn(dir))

    info.partFileIn(dir).writeText("partial")
    manager(info).delete("test")
    assertFalse(info.fileIn(dir).exists())
    assertFalse(info.partFileIn(dir).exists())
    // Deleting again is fine.
    manager(info).delete("test")
  }

  // --- manifest --------------------------------------------------------------

  @Test
  fun bundledManifestHasTheAndroidModels() {
    val android = ModelManifest.android
    assertTrue(android.isNotEmpty())
    assertTrue(android.all { ModelManifest.PLATFORM_ANDROID in it.recommendedFor })
    assertTrue(android.all { it.sha256.matches(Regex("[0-9a-f]{64}")) && it.sizeBytes > 0 })
    assertTrue(android.all { it.file == "ggml-${it.id}.bin" })
    // The Android default model is downloadable.
    val default = ModelManifest.find(Settings.DEFAULT_LOCAL_MODEL)
    assertTrue(default != null && default in android)
  }

  @Test
  fun managerUsesTheManifestFileName() {
    val manager = ModelManager(dir, client)
    val model = ModelManifest.android.first()
    assertEquals(File(dir, model.file), manager.fileFor(model.id))
  }

  @Test
  fun invalidManifestIsRejected() {
    for (json in listOf("", "[]", """{"models":[{"id":"x"}]}""", """{"models":[{"id":"x","file":"f","url":"u",
      "sizeBytes":"5","sha256":"s","languages":[],"recommendedFor":[]}]}""")) {
      assertThrows<ModelException.Manifest>(json) { ModelManifest.parse(json) }
    }
  }
}
