package dev.openwispr.data

import dev.openwispr.core.HistorySettings
import dev.openwispr.ime.HistoryEntry
import dev.openwispr.ime.HistoryWriter
import dev.openwispr.ime.InsertOutcome
import java.io.File
import kotlinx.coroutines.test.runTest
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.io.TempDir

/** Pure file IO tests of the JSON-lines history. Mirrors `crates/openwispr-core/src/history.rs`. */
class HistoryStoreTest {
  @TempDir
  lateinit var dir: File

  private var settings = HistorySettings(enabled = true, maxEntries = 10)

  private fun entry(id: String, outcome: InsertOutcome = InsertOutcome.Committed) = HistoryEntry(
    id = id,
    timestampMs = 1_700_000_000_000,
    text = "Text $id. ",
    rawText = "text $id",
    engine = "local",
    durationMs = 1500,
    outcome = outcome,
  )

  private fun store(file: File = File(dir, HistoryStore.FILE_NAME)) = HistoryStore(file, { settings })

  private fun HistoryStore.ids(): List<String> = list().map { it.id }

  @Test
  fun missingFileIsEmpty() {
    assertTrue(store().list().isEmpty())
  }

  @Test
  fun appendAndListRoundTrip() {
    val s = store()
    val copied = entry("b", InsertOutcome.CopiedOnly("no text field had input"))
    s.appendBlocking(entry("a"))
    s.appendBlocking(copied)
    assertEquals(listOf(entry("a"), copied), s.list())

    // Another store on the same file sees the same entries.
    assertEquals(listOf("a", "b"), store().ids())
    val lines = s.file.readLines()
    assertEquals(2, lines.size)
    assertEquals(
      """{"id":"a","timestamp":1700000000000,"text":"Text a. ","rawText":"text a","engine":"local",""" +
        """"durationMs":1500,"outcome":{"kind":"committed"}}""",
      lines[0],
    )
    assertTrue(lines[1].endsWith(""""outcome":{"kind":"copiedOnly","reason":"no text field had input"}}"""))
  }

  @Test
  fun capIsEnforced() {
    settings = settings.copy(maxEntries = 3)
    val s = store()
    for (id in listOf("1", "2", "3", "4", "5")) s.appendBlocking(entry(id))
    assertEquals(listOf("3", "4", "5"), s.ids())
    assertEquals(3, s.file.readLines().size)
    // No temp files left behind by the rewrite.
    assertEquals(listOf(HistoryStore.FILE_NAME), dir.list()!!.toList())
  }

  @Test
  fun loweringTheCapTrimsOnNextAppend() {
    val s = store()
    for (id in listOf("1", "2", "3", "4")) s.appendBlocking(entry(id))
    settings = settings.copy(maxEntries = 2)
    assertEquals(4, s.list().size)
    s.appendBlocking(entry("5"))
    assertEquals(listOf("4", "5"), s.ids())
  }

  @Test
  fun capOfOneKeepsOnlyTheNewest() {
    settings = settings.copy(maxEntries = 1)
    val s = store()
    s.appendBlocking(entry("1"))
    s.appendBlocking(entry("2"))
    assertEquals(listOf("2"), s.ids())
  }

  @Test
  fun zeroCapKeepsNothing() {
    settings = settings.copy(maxEntries = 0)
    val s = store()
    s.appendBlocking(entry("1"))
    assertTrue(s.list().isEmpty())
  }

  @Test
  fun disabledWritesNothing() = runTest {
    settings = settings.copy(enabled = false)
    val s = store()
    s.appendBlocking(entry("1"))
    assertFalse(s.file.exists())

    // Through the HistoryWriter port as the IME uses it.
    val writer: HistoryWriter = s
    writer.append(entry("2"))
    assertFalse(s.file.exists())
  }

  @Test
  fun writerAppendsWhenEnabled() = runTest {
    val writer: HistoryWriter = store()
    writer.append(entry("1"))
    assertEquals(listOf("1"), store().ids())
  }

  @Test
  fun disablingKeepsExistingEntries() {
    val s = store()
    s.appendBlocking(entry("1"))
    settings = settings.copy(enabled = false)
    s.appendBlocking(entry("2"))
    assertEquals(listOf("1"), s.ids())
  }

  @Test
  fun deleteRemovesOnlyThatEntry() {
    val s = store()
    for (id in listOf("1", "2", "3")) s.appendBlocking(entry(id))
    assertTrue(s.delete("2"))
    assertEquals(listOf("1", "3"), s.ids())
    assertFalse(s.delete("missing"))
    assertEquals(listOf("1", "3"), s.ids())
  }

  @Test
  fun clearRemovesEverything() {
    val s = store()
    s.appendBlocking(entry("1"))
    s.clear()
    assertTrue(s.list().isEmpty())
    assertFalse(s.file.exists())
    // Clearing an already-empty history is fine.
    s.clear()
    s.appendBlocking(entry("2"))
    assertEquals(listOf("2"), s.ids())
  }

  @Test
  fun corruptAndTruncatedLinesAreSkipped() {
    val s = store()
    s.appendBlocking(entry("1"))
    // Simulate a crash mid-write: a partial line without a newline.
    s.file.appendText("""{"id":"broken","tim""")
    assertEquals(listOf("1"), s.ids())

    s.appendBlocking(entry("2"))
    assertEquals(listOf("1", "2"), s.ids())
  }

  @Test
  fun rewriteDropsUnreadableLines() {
    val s = store()
    s.file.writeText("not json\n")
    s.appendBlocking(entry("1"))
    assertTrue(s.delete("1"))
    assertEquals("", s.file.readText())
  }

  @Test
  fun decodeRejectsWrongTypesAndUnknownOutcomes() {
    val good = HistoryStore.encode(entry("1"))
    assertEquals(entry("1"), HistoryStore.decode(good))
    assertNull(HistoryStore.decode(good.replace("1700000000000", "\"1700000000000\"")))
    assertNull(HistoryStore.decode(good.replace("committed", "pasted")))
    assertNull(HistoryStore.decode(good.replace("\"rawText\"", "\"raw\"")))
    assertNull(HistoryStore.decode("[]"))
  }

  @Test
  fun createsParentDirectory() {
    val s = store(File(File(dir, "data"), HistoryStore.FILE_NAME))
    s.appendBlocking(entry("1"))
    assertEquals(listOf("1"), s.ids())
  }
}
