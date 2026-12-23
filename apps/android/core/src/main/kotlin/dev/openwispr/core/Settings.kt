// User settings: the cross-platform settings schema, JSON decode/encode with
// versioned migration, and validation.
// Port of `crates/openwispr-core/src/settings.rs`.
//
// Field names are identical on every platform (spec *Settings schema*). Every
// property has a default, so older or partial documents load, and unknown keys
// are ignored. Android keeps the document as a string (DataStore), so this
// file works on strings, not files: a corrupt document, or one written by a
// newer version, yields the defaults plus a [LoadWarning] the UI shows.
//
// Differences from Rust:
// - `stt.localModel` defaults to `base.en-q5_1` (the Android platform default).
// - `validate()` returns a normalized copy instead of mutating in place.
// - `maxRecordingSeconds` and `history.maxEntries` are `Int`, so values above
//   `Int.MAX_VALUE` count as corrupt (Rust accepts up to `u32`/`usize`).
// - `hotkey`, `inputDevice` and `insertion.method`/`restoreDelayMs` are
//   desktop-only. They are kept so a document round-trips unchanged.
//
// kotlinx.serialization decodes quoted numbers and booleans ("300", "true")
// even with isLenient = false. serde rejects them, so every Int, Long and
// Boolean property here goes through the strict serializers at the bottom.

@file:UseSerializers(StrictIntSerializer::class, StrictLongSerializer::class, StrictBooleanSerializer::class)

package dev.openwispr.core

import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.UseSerializers
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.longOrNull

/** How the dictation key/button starts and stops a recording. Rust `hotkey_machine::Mode`. */
@Serializable
enum class ActivationMode {
  /** Record while held. */
  @SerialName("hold") HOLD,

  /** Press to start, press again to stop. */
  @SerialName("toggle") TOGGLE,
}

/** Which speech-to-text engine to use. */
@Serializable
enum class SttEngine {
  /** whisper.cpp with a downloaded GGML model. */
  @SerialName("local") LOCAL,

  /** Cloud provider with the user's own API key. */
  @SerialName("cloud") CLOUD,
}

/** How the transcript is cleaned up before insertion. */
@Serializable
enum class CleanupMode {
  /** The transcript as returned by the STT engine. */
  @SerialName("raw") RAW,

  /** Offline rules (filler removal, spacing, capitalization). */
  @SerialName("rules") RULES,

  /** Rules, then an LLM pass with timeout and fallback to the rules output. */
  @SerialName("llm") LLM,
}

/** LLM provider for [CleanupMode.LLM]. */
@Serializable
enum class CleanupProvider {
  @SerialName("anthropic") ANTHROPIC,
  @SerialName("openai") OPENAI,
}

/** How text is inserted. Desktop only; Android always commits through the IME. */
@Serializable
enum class InsertionMethod {
  /** Clipboard + paste chord, then restore the previous clipboard. */
  @SerialName("paste") PASTE,

  /** Synthesized key events. */
  @SerialName("type") TYPE,
}

@Serializable
data class SttSettings(
  val engine: SttEngine = SttEngine.LOCAL,
  /** Model ID from `shared/models.json`. */
  val localModel: String = Settings.DEFAULT_LOCAL_MODEL,
  /** `"en"`, `"auto"` or an ISO-639-1 code. */
  val language: String = Settings.DEFAULT_LANGUAGE,
  val cloudModel: String = Settings.DEFAULT_CLOUD_STT_MODEL,
)

@Serializable
data class CleanupSettings(
  val mode: CleanupMode = CleanupMode.RULES,
  val provider: CleanupProvider = CleanupProvider.ANTHROPIC,
  /**
   * Each provider has its own model field, so switching [provider] never
   * sends a Claude model ID to OpenAI or the reverse.
   */
  val anthropicModel: String = Settings.DEFAULT_ANTHROPIC_MODEL,
  val openaiModel: String = Settings.DEFAULT_OPENAI_MODEL,
  val timeoutMs: Long = Settings.DEFAULT_CLEANUP_TIMEOUT_MS,
) {
  /** Model ID for the selected [provider]. */
  val model: String
    get() = when (provider) {
      CleanupProvider.ANTHROPIC -> anthropicModel
      CleanupProvider.OPENAI -> openaiModel
    }
}

@Serializable
data class DictionarySettings(
  /** Preferred spellings passed to STT and cleanup. */
  val vocabulary: List<String> = emptyList(),
  val replacements: List<Replacement> = emptyList(),
)

/** Rust `insert::InsertionOptions`. Desktop only except [appendTrailingSpace]. */
@Serializable
data class InsertionSettings(
  val method: InsertionMethod = InsertionMethod.PASTE,
  val restoreClipboard: Boolean = true,
  /** How long the target gets to read the clipboard before it is restored. */
  val restoreDelayMs: Long = Settings.DEFAULT_RESTORE_DELAY_MS,
  val appendTrailingSpace: Boolean = true,
)

@Serializable
data class HistorySettings(
  val enabled: Boolean = true,
  val maxEntries: Int = Settings.DEFAULT_HISTORY_MAX_ENTRIES,
)

/** Root settings document. */
@Serializable
data class Settings(
  val version: Int = CURRENT_VERSION,
  /** Desktop only. */
  val hotkey: String = DEFAULT_HOTKEY,
  val activationMode: ActivationMode = ActivationMode.HOLD,
  /** Microphone name; `null` means the system default. Desktop only. */
  val inputDevice: String? = null,
  val maxRecordingSeconds: Int = DEFAULT_MAX_RECORDING_SECONDS,
  val stt: SttSettings = SttSettings(),
  val cleanup: CleanupSettings = CleanupSettings(),
  val dictionary: DictionarySettings = DictionarySettings(),
  val insertion: InsertionSettings = InsertionSettings(),
  val history: HistorySettings = HistorySettings(),
) {
  /**
   * Returns a copy with invalid combinations normalized, or `this` when
   * nothing needed to change.
   *
   * - An English-only model (`*.en`, `*.en-<quant>`) forces `stt.language = "en"`.
   * - `insertion.restoreDelayMs` is clamped to
   *   [MIN_RESTORE_DELAY_MS]..[MAX_RESTORE_DELAY_MS].
   */
  fun validate(): Settings {
    var result = this
    if (isEnglishOnlyModel(stt.localModel) && stt.language != "en") {
      result = result.copy(stt = result.stt.copy(language = "en"))
    }
    val delay = insertion.restoreDelayMs.coerceIn(MIN_RESTORE_DELAY_MS, MAX_RESTORE_DELAY_MS)
    if (delay != insertion.restoreDelayMs) {
      result = result.copy(insertion = result.insertion.copy(restoreDelayMs = delay))
    }
    return result
  }

  /** Encodes the full document, defaults included. */
  fun toJson(): String = JSON.encodeToString(serializer(), this)

  companion object {
    /** Schema version written by this build. */
    const val CURRENT_VERSION: Int = 1

    const val DEFAULT_HOTKEY: String = "Ctrl+Shift+Space"
    const val DEFAULT_MAX_RECORDING_SECONDS: Int = 300

    /** Android default local model (desktop uses `base.en`). Must exist in `shared/models.json`. */
    const val DEFAULT_LOCAL_MODEL: String = "base.en-q5_1"
    const val DEFAULT_LANGUAGE: String = "en"
    const val DEFAULT_CLOUD_STT_MODEL: String = "gpt-4o-mini-transcribe"

    const val DEFAULT_ANTHROPIC_MODEL: String = "claude-haiku-5-5"

    /** Same as Rust `DEFAULT_OPENAI_MODEL`; see the note there for how it was chosen. */
    const val DEFAULT_OPENAI_MODEL: String = "gpt-6-luna"
    const val DEFAULT_CLEANUP_TIMEOUT_MS: Long = 4000

    const val DEFAULT_HISTORY_MAX_ENTRIES: Int = 500

    const val DEFAULT_RESTORE_DELAY_MS: Long = 150

    /** Allowed range for `insertion.restoreDelayMs`. */
    const val MIN_RESTORE_DELAY_MS: Long = 50
    const val MAX_RESTORE_DELAY_MS: Long = 2000

    /**
     * Strict except for unknown keys: wrong types, `null` for a non-null field,
     * unknown enum values and non-standard JSON are all errors.
     */
    internal val JSON: Json = Json {
      ignoreUnknownKeys = true
      encodeDefaults = true
    }

    /** `true` for English-only whisper models such as `base.en` or `base.en-q5_1`. */
    fun isEnglishOnlyModel(id: String): Boolean = id.endsWith(".en") || id.contains(".en-")

    /**
     * Parses a settings document and runs version migrations. Does not
     * validate.
     *
     * @throws SettingsException.Corrupt if [text] isn't a valid settings object.
     * @throws SettingsException.UnsupportedVersion if it was written by a newer schema.
     */
    fun fromJson(text: String): Settings {
      val root = try {
        JSON.parseToJsonElement(text)
      } catch (e: IllegalArgumentException) {
        // SerializationException is an IllegalArgumentException.
        throw SettingsException.Corrupt("the settings are not valid JSON", e)
      }
      if (root !is JsonObject) {
        throw SettingsException.Corrupt("the settings must be a JSON object")
      }

      // Documents without a version are treated as current: partial documents must load.
      val version = when (val v = root["version"]) {
        null, JsonNull -> CURRENT_VERSION.toLong()
        else -> (v as? JsonPrimitive)?.takeUnless { it.isString }?.longOrNull?.takeIf { it >= 0 }
          ?: throw SettingsException.Corrupt("version must be a non-negative integer")
      }
      if (version > CURRENT_VERSION) {
        throw SettingsException.UnsupportedVersion(version)
      }
      val migrated = if (version < CURRENT_VERSION) migrate(root, version.toInt()) else root
      val current = JsonObject(migrated + ("version" to JsonPrimitive(CURRENT_VERSION)))

      val settings = try {
        JSON.decodeFromJsonElement(serializer(), current)
      } catch (e: IllegalArgumentException) {
        throw SettingsException.Corrupt("the settings have an invalid field", e)
      }
      settings.negativeField()?.let { field ->
        throw SettingsException.Corrupt("$field must not be negative")
      }
      return settings
    }

    /**
     * Loads a stored document.
     *
     * - `null` (nothing stored yet): defaults, no warning.
     * - Corrupt or from a newer version: defaults with a [LoadWarning]. The
     *   caller keeps the original string as a backup until the next save.
     * - Older version: migrated to [CURRENT_VERSION].
     *
     * The result is always [validate]d.
     */
    fun load(text: String?): LoadedSettings {
      if (text == null) return LoadedSettings(Settings(), warning = null)
      return try {
        LoadedSettings(fromJson(text).validate(), warning = null)
      } catch (e: SettingsException.UnsupportedVersion) {
        LoadedSettings(Settings(), LoadWarning.NewerVersion(e.version))
      } catch (e: SettingsException.Corrupt) {
        LoadedSettings(Settings(), LoadWarning.Corrupt)
      }
    }

    /**
     * Migration hook: upgrades a raw document from [from] to [CURRENT_VERSION].
     * Add one step per schema bump; each step renames or reshapes fields so the
     * serializer can read the result.
     */
    private fun migrate(root: JsonObject, from: Int): JsonObject =
      (from until CURRENT_VERSION).fold(root) { doc, version ->
        when (version) {
          // v0 (pre-release documents) already has the v1 layout.
          0 -> doc
          // Future bumps go here, e.g. `1 -> migrateV1ToV2(doc)`.
          else -> doc
        }
      }
  }

  /** Name of the first field Rust stores unsigned that holds a negative value. */
  private fun negativeField(): String? = when {
    maxRecordingSeconds < 0 -> "maxRecordingSeconds"
    cleanup.timeoutMs < 0 -> "cleanup.timeoutMs"
    insertion.restoreDelayMs < 0 -> "insertion.restoreDelayMs"
    history.maxEntries < 0 -> "history.maxEntries"
    else -> null
  }
}

/** Why [Settings.fromJson] rejected a document. */
sealed class SettingsException(message: String, cause: Throwable? = null) : Exception(message, cause) {
  /** Not JSON, not an object, or a field has the wrong type or value. */
  class Corrupt(message: String, cause: Throwable? = null) : SettingsException(message, cause)

  /** Written by a newer schema version. */
  class UnsupportedVersion(val version: Long) :
    SettingsException("unsupported settings version $version (this build reads up to ${Settings.CURRENT_VERSION})")
}

/** Why [Settings.load] fell back to defaults. Shown to the user. */
sealed interface LoadWarning {
  /** User-facing explanation. */
  val message: String

  /** The document couldn't be parsed. */
  data object Corrupt : LoadWarning {
    override val message: String = "The settings file was corrupt, so the defaults are in use."
  }

  /** The document was written by a newer schema version. */
  data class NewerVersion(val version: Long) : LoadWarning {
    override val message: String =
      "The settings file is from a newer version of OpenWispr (version $version), so the defaults are in use."
  }
}

/** Result of [Settings.load]. */
data class LoadedSettings(
  val settings: Settings,
  /** Non-null when the document was unusable and defaults were substituted. */
  val warning: LoadWarning?,
)

/**
 * Reads an unquoted JSON primitive and converts it with [convert], which
 * returns `null` for the wrong kind (e.g. `300.5` for an Int). Quoted strings
 * are always rejected.
 */
private inline fun <T : Any> JsonDecoder.decodeStrictPrimitive(kind: String, convert: (JsonPrimitive) -> T?): T {
  val element = decodeJsonElement()
  val primitive = element as? JsonPrimitive
  return primitive?.takeUnless { it.isString }?.let(convert)
    ?: throw SerializationException("expected a JSON $kind, got $element")
}

/** `Int` that rejects quoted numbers. */
internal object StrictIntSerializer : KSerializer<Int> {
  override val descriptor: SerialDescriptor =
    PrimitiveSerialDescriptor("dev.openwispr.core.StrictInt", PrimitiveKind.INT)

  override fun serialize(encoder: Encoder, value: Int) = encoder.encodeInt(value)

  override fun deserialize(decoder: Decoder): Int =
    (decoder as? JsonDecoder)?.decodeStrictPrimitive("integer") { it.intOrNull } ?: decoder.decodeInt()
}

/** `Long` that rejects quoted numbers. */
internal object StrictLongSerializer : KSerializer<Long> {
  override val descriptor: SerialDescriptor =
    PrimitiveSerialDescriptor("dev.openwispr.core.StrictLong", PrimitiveKind.LONG)

  override fun serialize(encoder: Encoder, value: Long) = encoder.encodeLong(value)

  override fun deserialize(decoder: Decoder): Long =
    (decoder as? JsonDecoder)?.decodeStrictPrimitive("integer") { it.longOrNull } ?: decoder.decodeLong()
}

/** `Boolean` that rejects quoted `"true"`/`"false"`. */
internal object StrictBooleanSerializer : KSerializer<Boolean> {
  override val descriptor: SerialDescriptor =
    PrimitiveSerialDescriptor("dev.openwispr.core.StrictBoolean", PrimitiveKind.BOOLEAN)

  override fun serialize(encoder: Encoder, value: Boolean) = encoder.encodeBoolean(value)

  override fun deserialize(decoder: Decoder): Boolean =
    (decoder as? JsonDecoder)?.decodeStrictPrimitive("boolean") { it.booleanOrNull } ?: decoder.decodeBoolean()
}
