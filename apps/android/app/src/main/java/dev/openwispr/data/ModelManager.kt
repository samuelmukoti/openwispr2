// Whisper model manager: the manifest (`shared/models.json`, packaged as a
// :core resource), install checks, verified downloads and deletion.
// Port of `crates/openwispr-core/src/models.rs`.
//
// - Downloads stream into `<file>.part` while hashing with SHA-256, so a
//   60 MB model is never buffered in memory.
// - Only a file whose hash matches the manifest is renamed (atomically) to its
//   final name. On a mismatch, or any other failure or cancellation, the
//   `.part` file is deleted.
// - The download URL comes from [ModelInfo.url], so tests can point a
//   [ModelInfo] at MockWebServer.
//
// Plain JVM: java.io/java.nio and OkHttp only, no android.* classes. The app
// passes `filesDir/models` as the directory.

package dev.openwispr.data

import dev.openwispr.core.Settings
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InterruptedIOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.logging.Logger
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.longOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response

/** One downloadable GGML model from the manifest. */
data class ModelInfo(
  val id: String,
  /** File name inside the models directory. */
  val file: String,
  val url: String,
  val sizeBytes: Long,
  /** Lowercase hex SHA-256 of the complete file. */
  val sha256: String,
  /** ISO language codes, or `"*"` for multilingual models. */
  val languages: List<String>,
  /** `"desktop"` and/or `"android"`. */
  val recommendedFor: List<String>,
) {
  /** Final path of this model inside [dir]. */
  fun fileIn(dir: File): File = File(dir, file)

  /** Path of the in-progress download inside [dir]. */
  fun partFileIn(dir: File): File = File(dir, file + ModelManifest.PART_SUFFIX)

  /** `true` if the model file exists in [dir] and has the manifest size. */
  fun isInstalledIn(dir: File): Boolean {
    val f = fileIn(dir)
    return f.isFile && f.length() == sizeBytes
  }

  /** Removes the model file and any leftover `.part` file. Missing files are not an error. */
  fun deleteFrom(dir: File) {
    deleteIfExists(fileIn(dir))
    deleteIfExists(partFileIn(dir))
  }
}

/** The parsed `shared/models.json`. */
object ModelManifest {
  /** Suffix of the in-progress download file next to the final model file. */
  const val PART_SUFFIX: String = ".part"

  const val PLATFORM_ANDROID: String = "android"

  private const val RESOURCE: String = "/models.json"

  /**
   * Parses a manifest document.
   *
   * @throws ModelException.Manifest if it isn't a valid manifest.
   */
  fun parse(json: String): List<ModelInfo> = try {
    Json.parseToJsonElement(json).jsonObject.getValue("models").jsonArray.map { element ->
      val o = element.jsonObject
      ModelInfo(
        id = o.string("id"),
        file = o.string("file"),
        url = o.string("url"),
        sizeBytes = (o.getValue("sizeBytes") as JsonPrimitive).takeUnless { it.isString }?.longOrNull
          ?.takeIf { it >= 0 } ?: throw IllegalArgumentException("sizeBytes must be a non-negative integer"),
        sha256 = o.string("sha256"),
        languages = o.strings("languages"),
        recommendedFor = o.strings("recommendedFor"),
      )
    }
  } catch (e: IllegalArgumentException) {
    // SerializationException is an IllegalArgumentException.
    throw ModelException.Manifest(e)
  } catch (e: NoSuchElementException) {
    throw ModelException.Manifest(e)
  } catch (e: ClassCastException) {
    throw ModelException.Manifest(e)
  }

  /** Every model in the manifest bundled with :core. */
  val all: List<ModelInfo> by lazy {
    // The resource is a build input covered by ModelManagerTest, so a failure here is a build bug.
    val stream = Settings::class.java.getResourceAsStream(RESOURCE)
      ?: error("models.json is missing from the :core resources")
    parse(stream.use { it.readBytes().decodeToString() })
  }

  /** Models recommended for Android, in manifest order. */
  val android: List<ModelInfo> by lazy { all.filter { PLATFORM_ANDROID in it.recommendedFor } }

  /** Looks up a model by ID, or `null` if the manifest has no such model. */
  fun find(id: String): ModelInfo? = all.firstOrNull { it.id == id }

  private fun JsonObject.string(key: String): String {
    val value = getValue(key).jsonPrimitive
    require(value.isString) { "$key must be a string" }
    return value.content
  }

  private fun JsonObject.strings(key: String): List<String> =
    (getValue(key) as JsonArray).map { it.jsonPrimitive.also { p -> require(p.isString) }.content }
}

/** Model download and manifest failures. [message] is user-facing. */
sealed class ModelException(message: String, cause: Throwable? = null) : Exception(message, cause) {
  class UnknownModel(val id: String) : ModelException("Unknown speech model \"$id\".")

  class Manifest(cause: Throwable? = null) : ModelException("The model list is invalid.", cause)

  class AlreadyDownloading(val id: String) : ModelException("This model is already downloading.")

  class Http(val status: Int) : ModelException("The model download failed (HTTP $status).")

  class Network(cause: Throwable? = null) :
    ModelException("Couldn't download the model. Check your internet connection.", cause)

  class Timeout(cause: Throwable? = null) : ModelException("The model download timed out.", cause)

  class Checksum(val id: String, val expected: String, val actual: String) :
    ModelException("The downloaded model was damaged (checksum mismatch), so it was deleted. Try again.")

  class Storage(cause: Throwable? = null) :
    ModelException("Couldn't save the model. Check that the device has enough free space.", cause)
}

/** Progress of a [ModelManager.download]. */
sealed interface DownloadState {
  /**
   * [downloaded] never decreases; [total] stays constant: the response's
   * `Content-Length`, or the manifest size when the server doesn't send one.
   */
  data class Progress(val downloaded: Long, val total: Long) : DownloadState {
    /** 0.0..1.0, for a progress bar. */
    val fraction: Float get() = if (total <= 0) 0f else (downloaded.toFloat() / total).coerceIn(0f, 1f)
  }

  /** Verified and installed at [file]. Always the last emission. */
  data class Installed(val file: File) : DownloadState
}

/**
 * Downloads, checks and deletes models in [dir] (`filesDir/models` in the app).
 *
 * @param models the manifest to look IDs up in (Android models by default).
 */
class ModelManager(
  val dir: File,
  private val client: OkHttpClient,
  val models: List<ModelInfo> = ModelManifest.android,
  private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) {
  /** IDs with a download in progress, so two never write the same `.part` file. */
  private val active = ConcurrentHashMap.newKeySet<String>()

  /** @throws ModelException.UnknownModel if [id] isn't in [models]. */
  fun find(id: String): ModelInfo = models.firstOrNull { it.id == id } ?: throw ModelException.UnknownModel(id)

  /** Final path of model [id]; `ggml-<id>.bin` for IDs outside [models]. */
  fun fileFor(id: String): File =
    models.firstOrNull { it.id == id }?.fileIn(dir) ?: File(dir, "ggml-$id.bin")

  /** `true` if [id] is installed with the manifest size. Unknown IDs are never installed. */
  fun isInstalled(id: String): Boolean = models.firstOrNull { it.id == id }?.isInstalledIn(dir) == true

  fun isDownloading(id: String): Boolean = id in active

  /**
   * Deletes model [id] and any partial download.
   *
   * @throws ModelException.UnknownModel for an unknown ID.
   * @throws ModelException.Storage if a file couldn't be deleted.
   */
  fun delete(id: String) {
    try {
      find(id).deleteFrom(dir)
    } catch (e: IOException) {
      throw ModelException.Storage(e)
    }
  }

  /**
   * Downloads [id] into [dir] and verifies its SHA-256. Emits [DownloadState.Progress]
   * once before the first byte and after every chunk, then [DownloadState.Installed].
   * Runs on the IO dispatcher. Cancelling the collector stops the download and deletes the `.part` file.
   *
   * The flow fails with a [ModelException] (e.g. [ModelException.Checksum]).
   */
  fun download(id: String): Flow<DownloadState> = flow {
    val info = find(id)
    if (!active.add(info.id)) throw ModelException.AlreadyDownloading(info.id)
    try {
      val file = downloadModel(client, info, dir) { downloaded, total ->
        emit(DownloadState.Progress(downloaded, total))
      }
      emit(DownloadState.Installed(file))
    } finally {
      active.remove(info.id)
    }
  }.flowOn(ioDispatcher)
}

private val logger: Logger = Logger.getLogger(ModelManager::class.java.name)

private const val BUFFER_SIZE = 64 * 1024

/**
 * Blocking download of [info] into [dir] with SHA-256 verification: streams into
 * `<file>.part`, then [installVerified]. Returns the final file. Call it on an
 * IO thread. [progress] is a suspend callback so a flow can emit from it; it
 * is also where cancellation is checked between chunks.
 *
 * @throws ModelException on any failure. The `.part` file is deleted on every
 *   failure and on cancellation.
 */
suspend fun downloadModel(
  client: OkHttpClient,
  info: ModelInfo,
  dir: File,
  progress: suspend (downloaded: Long, total: Long) -> Unit,
): File {
  if (!dir.isDirectory && !dir.mkdirs() && !dir.isDirectory) {
    throw ModelException.Storage(IOException("couldn't create the models directory"))
  }
  val part = info.partFileIn(dir)
  val actual = try {
    streamToPart(client, info, part, progress)
  } catch (e: Throwable) {
    // Includes CancellationException: a cancelled download leaves nothing behind.
    discard(part)
    // A cancelled call fails with "Canceled"; report the cancellation, not a network error.
    currentCoroutineContext().ensureActive()
    throw when (e) {
      is ModelException -> e
      is InterruptedIOException -> ModelException.Timeout(e)
      is IOException -> ModelException.Network(e)
      else -> e
    }
  }
  return installVerified(info, part, info.fileIn(dir), actual)
}

/**
 * The hash/rename step: if [actualSha256] matches the manifest (case-insensitive),
 * atomically renames [part] to [dest] (replacing any existing file) and returns
 * [dest]. Otherwise deletes [part] and throws [ModelException.Checksum].
 *
 * @throws ModelException.Storage if the rename fails (the `.part` file is deleted).
 */
fun installVerified(info: ModelInfo, part: File, dest: File, actualSha256: String): File {
  if (!actualSha256.equals(info.sha256, ignoreCase = true)) {
    discard(part)
    logger.warning("model ${info.id} failed SHA-256 verification")
    throw ModelException.Checksum(info.id, info.sha256, actualSha256)
  }
  try {
    try {
      Files.move(part.toPath(), dest.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
    } catch (e: AtomicMoveNotSupportedException) {
      // Same directory, so this only happens on unusual filesystems.
      Files.move(part.toPath(), dest.toPath(), StandardCopyOption.REPLACE_EXISTING)
    }
  } catch (e: IOException) {
    discard(part)
    throw ModelException.Storage(e)
  }
  logger.info("model ${info.id} downloaded and verified")
  return dest
}

/** Lowercase hex SHA-256 of [bytes]. */
fun sha256Hex(bytes: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(bytes).toHex()

/** Streams the response body into [part], returning its lowercase hex SHA-256. */
private suspend fun streamToPart(
  client: OkHttpClient,
  info: ModelInfo,
  part: File,
  progress: suspend (Long, Long) -> Unit,
): String {
  val request = Request.Builder().url(info.url).get().build()
  // Blocking call: cancellation is checked between chunks, and OkHttp's read
  // timeout bounds a stalled connection.
  return readBody(client.newCall(request).execute(), info, part, progress)
}

private suspend fun readBody(
  response: Response,
  info: ModelInfo,
  part: File,
  progress: suspend (Long, Long) -> Unit,
): String {
  response.use {
    if (!response.isSuccessful) {
      logger.warning("model ${info.id} download failed: HTTP ${response.code}")
      throw ModelException.Http(response.code)
    }
    val body = response.body
    val total = body.contentLength().takeIf { it >= 0 } ?: info.sizeBytes
    val digest = MessageDigest.getInstance("SHA-256")
    var downloaded = 0L
    progress(downloaded, total)

    val out = try {
      FileOutputStream(part)
    } catch (e: IOException) {
      throw ModelException.Storage(e)
    }
    out.use { file ->
      body.byteStream().use { input ->
        val buffer = ByteArray(BUFFER_SIZE)
        while (true) {
          currentCoroutineContext().ensureActive()
          val n = input.read(buffer)
          if (n < 0) break
          if (n == 0) continue
          digest.update(buffer, 0, n)
          try {
            file.write(buffer, 0, n)
          } catch (e: IOException) {
            throw ModelException.Storage(e)
          }
          downloaded += n
          progress(downloaded, total)
        }
      }
      try {
        file.flush()
        file.fd.sync()
      } catch (e: IOException) {
        throw ModelException.Storage(e)
      }
    }
    return digest.digest().toHex()
  }
}

private fun ByteArray.toHex(): String = joinToString("") { "%02x".format(it.toInt() and 0xff) }

private fun deleteIfExists(file: File) {
  Files.deleteIfExists(file.toPath())
}

private fun discard(part: File) {
  try {
    Files.deleteIfExists(part.toPath())
  } catch (e: IOException) {
    logger.warning("couldn't delete partial model download (${e.javaClass.simpleName})")
  }
}
