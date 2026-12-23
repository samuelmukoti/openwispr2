// Local dictation history as an app-private JSON-lines file
// (`filesDir/history.jsonl`), one entry per line, oldest first.
// Port of `crates/openwispr-core/src/history.rs`.
//
// - Appends are skipped entirely when history is disabled.
// - The file is capped at `maxEntries`. When an append would exceed the cap,
//   the file is rewritten atomically with only the newest entries.
// - Unparseable lines (e.g. a write cut off by a crash) are skipped when
//   reading and dropped on the next rewrite.
//
// Line schema (shared with desktop): {id, timestamp, text, rawText, engine,
// durationMs, outcome}. `outcome` is `{"kind":"committed"}` (Android only: the
// IME's commitText) or `{"kind":"copiedOnly","reason":...}`.
//
// Plain JVM file IO, no android.* classes. Transcript text is never logged.

package dev.openwispr.data

import dev.openwispr.core.HistorySettings
import dev.openwispr.ime.HistoryEntry
import dev.openwispr.ime.HistoryWriter
import dev.openwispr.ime.InsertOutcome
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import java.util.logging.Logger
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.longOrNull
import kotlinx.serialization.json.put

/**
 * JSON-lines history store. Every operation holds a per-file lock, so the IME
 * and the Activity can each have an instance on the same file.
 *
 * @param settings read on every call, so a changed setting applies to the
 *   next operation. A lower cap takes effect on the next append. Disabling
 *   doesn't delete existing entries; call [clear] for that.
 */
class HistoryStore(
  val file: File,
  private val settings: () -> HistorySettings,
  private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
) : HistoryWriter {
  private val lock: Any = LOCKS.computeIfAbsent(file.absolutePath) { Any() }

  /** [HistoryWriter] for the IME: [appendBlocking] on the IO dispatcher. */
  override suspend fun append(entry: HistoryEntry) {
    withContext(ioDispatcher) { appendBlocking(entry) }
  }

  /** Records [entry]. Does nothing when history is disabled. */
  fun appendBlocking(entry: HistoryEntry): Unit = synchronized(lock) {
    val current = settings()
    if (!current.enabled) return
    val max = current.maxEntries.coerceAtLeast(0)

    val bytes = readOrEmpty()
    val existing = parseEntries(bytes)
    if (existing.size >= max) {
      // Over the cap: keep the newest `max - 1` plus the new entry.
      val kept = existing.takeLast((max - 1).coerceAtLeast(0))
      writeEntries(if (max > 0) kept + entry else kept)
      return
    }

    val line = StringBuilder()
    // Terminate a line cut off by an earlier crash so it doesn't absorb this entry.
    if (bytes.isNotEmpty() && bytes.last() != NEWLINE) line.append('\n')
    line.append(encode(entry)).append('\n')
    file.parentFile?.let { if (!it.isDirectory) it.mkdirs() }
    FileOutputStream(file, true).use { out ->
      out.write(line.toString().encodeToByteArray())
      out.fd.sync()
    }
  }

  /** All entries, oldest first. A missing file is an empty history. */
  fun list(): List<HistoryEntry> = synchronized(lock) { parseEntries(readOrEmpty()) }

  /** Removes the entry with [id]. Returns `false` if there was none. */
  fun delete(id: String): Boolean = synchronized(lock) {
    val entries = parseEntries(readOrEmpty())
    val kept = entries.filter { it.id != id }
    if (kept.size == entries.size) return false
    writeEntries(kept)
    true
  }

  /** Deletes every entry (removes the file). */
  fun clear(): Unit = synchronized(lock) {
    Files.deleteIfExists(file.toPath())
  }

  /** Callers hold [lock], so the file can't vanish between the check and the read. */
  private fun readOrEmpty(): ByteArray = if (file.exists()) file.readBytes() else ByteArray(0)

  /** Rewrites the file with [entries] via a temp file and a rename. */
  private fun writeEntries(entries: List<HistoryEntry>) {
    val bytes = buildString { entries.forEach { append(encode(it)).append('\n') } }.encodeToByteArray()
    writeAtomic(file, bytes)
  }

  companion object {
    /** File name inside the app's `filesDir`. */
    const val FILE_NAME: String = "history.jsonl"

    const val OUTCOME_COMMITTED: String = "committed"
    const val OUTCOME_COPIED_ONLY: String = "copiedOnly"

    private const val NEWLINE: Byte = '\n'.code.toByte()

    private val LOCKS = ConcurrentHashMap<String, Any>()
    private val TEMP_COUNTER = AtomicLong()
    private val logger: Logger = Logger.getLogger(HistoryStore::class.java.name)

    /** One JSON line (without the newline). */
    fun encode(entry: HistoryEntry): String = buildJsonObject {
      put("id", entry.id)
      put("timestamp", entry.timestampMs)
      put("text", entry.text)
      put("rawText", entry.rawText)
      put("engine", entry.engine)
      put("durationMs", entry.durationMs)
      put(
        "outcome",
        buildJsonObject {
          when (val outcome = entry.outcome) {
            InsertOutcome.Committed -> put("kind", OUTCOME_COMMITTED)
            is InsertOutcome.CopiedOnly -> {
              put("kind", OUTCOME_COPIED_ONLY)
              put("reason", outcome.reason)
            }
          }
        },
      )
    }.toString()

    /** Parses one line, or returns `null` if it isn't a valid entry. */
    fun decode(line: String): HistoryEntry? = try {
      val o = Json.parseToJsonElement(line).jsonObject
      val outcome = o.getValue("outcome").jsonObject
      HistoryEntry(
        id = o.string("id"),
        timestampMs = o.long("timestamp"),
        text = o.string("text"),
        rawText = o.string("rawText"),
        engine = o.string("engine"),
        durationMs = o.long("durationMs"),
        outcome = when (outcome.string("kind")) {
          OUTCOME_COMMITTED -> InsertOutcome.Committed
          OUTCOME_COPIED_ONLY -> InsertOutcome.CopiedOnly(outcome.string("reason"))
          else -> return null
        },
      )
    } catch (e: IllegalArgumentException) {
      // SerializationException is an IllegalArgumentException.
      null
    } catch (e: NoSuchElementException) {
      null
    } catch (e: ClassCastException) {
      null
    }

    private fun parseEntries(bytes: ByteArray): List<HistoryEntry> {
      val entries = ArrayList<HistoryEntry>()
      var skipped = 0
      for (line in bytes.decodeToString().split('\n')) {
        if (line.isBlank()) continue
        val entry = decode(line)
        if (entry != null) entries += entry else skipped++
      }
      if (skipped > 0) logger.warning("skipped $skipped unreadable history lines")
      return entries
    }

    private fun JsonObject.string(key: String): String {
      val value = getValue(key) as JsonPrimitive
      require(value.isString) { "$key must be a string" }
      return value.content
    }

    private fun JsonObject.long(key: String): Long {
      val value = getValue(key) as JsonPrimitive
      require(!value.isString) { "$key must be a number" }
      return requireNotNull(value.longOrNull?.takeIf { it >= 0 }) { "$key must be a non-negative integer" }
    }

    /**
     * Writes [bytes] to [path] via a temp file in the same directory followed
     * by a rename, so readers see either the old or the new file, never a
     * partial one. Rust `settings::write_atomic`.
     */
    private fun writeAtomic(path: File, bytes: ByteArray) {
      val dir = path.absoluteFile.parentFile ?: throw IOException("path has no parent directory")
      if (!dir.isDirectory && !dir.mkdirs() && !dir.isDirectory) throw IOException("couldn't create $dir")
      val tmp = File(dir, ".${path.name}.${TEMP_COUNTER.getAndIncrement()}.tmp")
      try {
        FileOutputStream(tmp).use { out ->
          out.write(bytes)
          out.fd.sync()
        }
        try {
          Files.move(tmp.toPath(), path.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        } catch (e: AtomicMoveNotSupportedException) {
          Files.move(tmp.toPath(), path.toPath(), StandardCopyOption.REPLACE_EXISTING)
        }
      } catch (e: IOException) {
        tmp.delete()
        throw e
      }
    }
  }
}
