package dev.openwispr.core

import dev.openwispr.core.Settings.Companion.CURRENT_VERSION
import dev.openwispr.core.Settings.Companion.DEFAULT_ANTHROPIC_MODEL
import dev.openwispr.core.Settings.Companion.DEFAULT_LOCAL_MODEL
import dev.openwispr.core.Settings.Companion.DEFAULT_OPENAI_MODEL
import dev.openwispr.core.Settings.Companion.MAX_RESTORE_DELAY_MS
import dev.openwispr.core.Settings.Companion.MIN_RESTORE_DELAY_MS
import dev.openwispr.core.Settings.Companion.isEnglishOnlyModel
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertSame
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.assertThrows

/**
 * The unit tests of `crates/openwispr-core/src/settings.rs`. Android stores the
 * document as a string, so the file-based Rust tests (backup copy, atomic save)
 * become string-based load tests here.
 */
class SettingsTest {
  @Test
  fun defaultsMatchSchema() {
    val actual = Json.parseToJsonElement(Settings().toJson())
    val expected = Json.parseToJsonElement(
      """
      {
        "version": 1,
        "hotkey": "Ctrl+Shift+Space",
        "activationMode": "hold",
        "inputDevice": null,
        "maxRecordingSeconds": 300,
        "stt": { "engine": "local", "localModel": "base.en-q5_1", "language": "en", "cloudModel": "gpt-4o-mini-transcribe" },
        "cleanup": { "mode": "rules", "provider": "anthropic", "anthropicModel": "claude-haiku-5-5", "openaiModel": "$DEFAULT_OPENAI_MODEL", "timeoutMs": 4000 },
        "dictionary": { "vocabulary": [], "replacements": [] },
        "insertion": { "method": "paste", "restoreClipboard": true, "restoreDelayMs": 150, "appendTrailingSpace": true },
        "history": { "enabled": true, "maxEntries": 500 }
      }
      """,
    )
    assertEquals(expected, actual)
  }

  @Test
  fun defaultLocalModelIsAnAndroidModelInTheManifest() {
    val manifest = Json.parseToJsonElement(readResource("/models.json")).jsonObject
    val model = manifest.getValue("models").jsonArray
      .map { it.jsonObject }
      .single { it.getValue("id").jsonPrimitive.content == DEFAULT_LOCAL_MODEL }
    val platforms = model.getValue("recommendedFor").jsonArray.map { it.jsonPrimitive.content }
    assertTrue("android" in platforms, "recommendedFor = $platforms")
  }

  @Test
  fun openaiModelIsARealId() {
    assertFalse(DEFAULT_OPENAI_MODEL.contains("verify"))
    assertFalse(DEFAULT_OPENAI_MODEL.contains('<'))
    assertTrue(DEFAULT_OPENAI_MODEL.startsWith("gpt-"))
  }

  @Test
  fun enumsSerializeLowercase() {
    for ((mode, s) in listOf(CleanupMode.RAW to "\"raw\"", CleanupMode.RULES to "\"rules\"", CleanupMode.LLM to "\"llm\"")) {
      assertEquals(s, Settings.JSON.encodeToString(CleanupMode.serializer(), mode))
      assertEquals(mode, Settings.JSON.decodeFromString(CleanupMode.serializer(), s))
    }
    assertThrows<IllegalArgumentException> {
      Settings.JSON.decodeFromString(CleanupMode.serializer(), "\"off\"")
    }
    assertEquals("\"openai\"", Settings.JSON.encodeToString(CleanupProvider.serializer(), CleanupProvider.OPENAI))
    assertEquals("\"cloud\"", Settings.JSON.encodeToString(SttEngine.serializer(), SttEngine.CLOUD))
    assertEquals("\"toggle\"", Settings.JSON.encodeToString(ActivationMode.serializer(), ActivationMode.TOGGLE))
    assertEquals("\"type\"", Settings.JSON.encodeToString(InsertionMethod.serializer(), InsertionMethod.TYPE))
  }

  @Test
  fun cleanupModelFollowsProvider() {
    val cleanup = CleanupSettings()
    assertEquals(DEFAULT_ANTHROPIC_MODEL, cleanup.model)
    assertEquals(DEFAULT_OPENAI_MODEL, cleanup.copy(provider = CleanupProvider.OPENAI).model)
  }

  @Test
  fun nothingStoredGivesDefaults() {
    assertEquals(LoadedSettings(Settings(), warning = null), Settings.load(null))
  }

  @Test
  fun partialDocumentLoadsAndUnknownFieldsAreIgnored() {
    val loaded = Settings.load(
      """
      {
        "hotkey": "Alt+Z",
        "activationMode": "toggle",
        "futureTopLevel": {"x": 1},
        "cleanup": { "mode": "llm", "provider": "openai", "futureField": true },
        "insertion": { "restoreDelayMs": 400 },
        "dictionary": { "vocabulary": ["Tauri"], "replacements": [{"from": "open whisper", "to": "OpenWispr"}] }
      }
      """,
    )
    assertNull(loaded.warning)
    val s = loaded.settings
    assertEquals(CURRENT_VERSION, s.version)
    assertEquals("Alt+Z", s.hotkey)
    assertEquals(ActivationMode.TOGGLE, s.activationMode)
    assertEquals(CleanupMode.LLM, s.cleanup.mode)
    assertEquals(CleanupProvider.OPENAI, s.cleanup.provider)
    assertEquals(DEFAULT_OPENAI_MODEL, s.cleanup.openaiModel)
    assertEquals(4000L, s.cleanup.timeoutMs)
    assertEquals(400L, s.insertion.restoreDelayMs)
    assertEquals(InsertionMethod.PASTE, s.insertion.method)
    assertTrue(s.insertion.restoreClipboard)
    assertEquals(listOf("Tauri"), s.dictionary.vocabulary)
    assertEquals("OpenWispr", s.dictionary.replacements[0].to)
    assertEquals(SttSettings(), s.stt)
    assertEquals(HistorySettings(), s.history)
  }

  @Test
  fun corruptDocumentGivesDefaultsAndAWarning() {
    val loaded = Settings.load("{ not json")
    assertEquals(Settings(), loaded.settings)
    assertEquals(LoadWarning.Corrupt, loaded.warning)
    assertTrue(loaded.warning!!.message.contains("corrupt"))
  }

  @Test
  fun wrongTypesCountAsCorrupt() {
    for (body in listOf(
      """{"insertion": {"restoreDelayMs": "slow"}}""",
      """{"cleanup": {"mode": "off"}}""",
      """{"version": "one"}""",
      """{"version": "1"}""",
      """{"version": 1.5}""",
      """{"version": -1}""",
      """{"hotkey": null}""",
      """{"stt": null}""",
      """{"maxRecordingSeconds": "300"}""",
      """{"cleanup": {"timeoutMs": "4000"}}""",
      """{"history": {"enabled": "true"}}""",
      """{"maxRecordingSeconds": 300.5}""",
      """{"maxRecordingSeconds": 3000000000}""",
      """{"history": {"enabled": 1}}""",
      """{"hotkey": 5}""",
      """{"hotkey": true}""",
      """{"dictionary": {"vocabulary": [1]}}""",
      """{"dictionary": {"vocabulary": "Tauri"}}""",
      """{"cleanup": {"timeoutMs": -1}}""",
      """{"insertion": {"restoreDelayMs": -5}}""",
      """{"history": {"maxEntries": -1}}""",
      """{"maxRecordingSeconds": -1}""",
      """{hotkey: "Alt+Z"}""",
      "[]",
      "null",
      "",
    )) {
      val loaded = Settings.load(body)
      assertEquals(LoadWarning.Corrupt, loaded.warning, "$body should be corrupt")
      assertEquals(Settings(), loaded.settings)
      assertThrows<SettingsException.Corrupt>(body) { Settings.fromJson(body) }
    }
  }

  @Test
  fun newerVersionGivesDefaultsAndAWarning() {
    val loaded = Settings.load("""{"version": 99, "hotkey": "Alt+Z"}""")
    assertEquals(Settings(), loaded.settings)
    assertEquals(LoadWarning.NewerVersion(99), loaded.warning)
    assertTrue(loaded.warning!!.message.contains("version 99"))
    val e = assertThrows<SettingsException.UnsupportedVersion> { Settings.fromJson("""{"version": 99}""") }
    assertEquals(99L, e.version)
  }

  @Test
  fun olderVersionIsMigrated() {
    val settings = Settings.fromJson("""{"version": 0, "hotkey": "Alt+Z"}""")
    assertEquals(CURRENT_VERSION, settings.version)
    assertEquals("Alt+Z", settings.hotkey)
  }

  @Test
  fun nullVersionIsCurrent() {
    assertEquals(CURRENT_VERSION, Settings.fromJson("""{"version": null}""").version)
  }

  @Test
  fun encodeThenLoadRoundTrips() {
    val settings = Settings(
      hotkey = "Ctrl+Alt+D",
      inputDevice = "USB Mic",
      cleanup = CleanupSettings(mode = CleanupMode.RAW),
      history = HistorySettings(maxEntries = 10),
      dictionary = DictionarySettings(
        vocabulary = listOf("Kotlin", "naïve"),
        replacements = listOf(Replacement("open whisper", "OpenWispr")),
      ),
    )
    val loaded = Settings.load(settings.toJson())
    assertNull(loaded.warning)
    assertEquals(settings, loaded.settings)
  }

  @Test
  fun encodedDocumentIsAnObjectWithEveryTopLevelField() {
    val doc = Json.parseToJsonElement(Settings().toJson()) as JsonObject
    assertEquals(
      setOf(
        "version", "hotkey", "activationMode", "inputDevice", "maxRecordingSeconds",
        "stt", "cleanup", "dictionary", "insertion", "history",
      ),
      doc.keys,
    )
  }

  @Test
  fun englishOnlyModelForcesEnglish() {
    var settings = Settings(stt = SttSettings(localModel = "base.en", language = "auto"))
    var validated = settings.validate()
    assertEquals("en", validated.stt.language)

    // The Android default is English-only too.
    settings = Settings(stt = SttSettings(language = "de"))
    validated = settings.validate()
    assertEquals("en", validated.stt.language)

    settings = Settings(stt = SttSettings(localModel = "base", language = "auto"))
    assertSame(settings, settings.validate())
  }

  @Test
  fun englishOnlyDetection() {
    assertTrue(isEnglishOnlyModel("base.en"))
    assertTrue(isEnglishOnlyModel("tiny.en-q5_1"))
    assertTrue(isEnglishOnlyModel("base.en-q5_1"))
    assertFalse(isEnglishOnlyModel("base"))
    assertFalse(isEnglishOnlyModel("small"))
    assertFalse(isEnglishOnlyModel("base-q5_1"))
    assertFalse(isEnglishOnlyModel("large-v3-turbo"))
  }

  @Test
  fun restoreDelayIsClamped() {
    val defaults = Settings()
    assertSame(defaults, defaults.validate())

    fun withDelay(ms: Long) = Settings(insertion = InsertionSettings(restoreDelayMs = ms))
    assertEquals(MIN_RESTORE_DELAY_MS, withDelay(0).validate().insertion.restoreDelayMs)
    assertEquals(MAX_RESTORE_DELAY_MS, withDelay(60_000).validate().insertion.restoreDelayMs)
    val atMax = withDelay(2000)
    assertSame(atMax, atMax.validate())
  }

  @Test
  fun loadAppliesValidation() {
    val s = Settings.load(
      """{"stt": {"localModel": "base.en", "language": "fr"}, "insertion": {"restoreDelayMs": 5}}""",
    ).settings
    assertEquals("en", s.stt.language)
    assertEquals(MIN_RESTORE_DELAY_MS, s.insertion.restoreDelayMs)
  }

  @Test
  fun fromJsonDoesNotValidate() {
    val s = Settings.fromJson("""{"stt": {"localModel": "base.en", "language": "fr"}}""")
    assertEquals("fr", s.stt.language)
  }
}
