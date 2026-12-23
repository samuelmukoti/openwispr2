// Speech-to-text and LLM cleanup ports, their typed errors, and the cloud
// provider clients on OkHttp. Port of `crates/openwispr-core/src/traits.rs`
// (Transcriber, Cleaner and their option types), `error.rs` (SttError,
// CleanupError) and `providers/` (the clients and the factory).
//
// - `OpenAiTranscriber`: OpenAI `/v1/audio/transcriptions` (cloud STT).
// - `AnthropicCleaner`: Anthropic `/v1/messages` (LLM cleanup).
// - `OpenAiCleaner`: OpenAI `/v1/chat/completions` (LLM cleanup).
//
// Every client is built from `(apiKey, baseUrl, client, model)`, so tests
// point `baseUrl` at MockWebServer. Keys are never logged: `toString()`
// redacts them, and error messages never contain keys, transcripts or
// upstream response bodies.
//
// Differences from Rust:
// - Errors are exceptions (`SttException`, `CleanupException`) thrown from
//   the suspend functions. Their `message` is the user-facing text. Network and
//   decode details are kept as the `cause`, never in the message.
// - Cancelling the calling coroutine cancels the HTTP call.

package dev.openwispr.core

import java.io.IOException
import java.io.InterruptedIOException
import java.util.concurrent.TimeUnit
import java.util.logging.Logger
import kotlin.coroutines.resume
import kotlin.coroutines.resumeWithException
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.DeserializationStrategy
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.addJsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put
import kotlinx.serialization.json.putJsonArray
import okhttp3.Call
import okhttp3.Callback
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartBody
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response

// ---------------------------------------------------------------------------
// Ports
// ---------------------------------------------------------------------------

/** Recorded audio: 16 kHz mono samples in `[-1.0, 1.0]`. */
class AudioClip(
  val samples: FloatArray,
  /** Always [AudioDsp.SAMPLE_RATE] (16 000) for clips handed to a [Transcriber]. */
  val sampleRate: Int = AudioDsp.SAMPLE_RATE,
) {
  /** Length of the clip in milliseconds (0 for a non-positive rate). */
  val durationMs: Long
    get() = if (sampleRate <= 0) 0 else samples.size.toLong() * 1000 / sampleRate

  /** Never prints the audio itself. */
  override fun toString(): String = "AudioClip(samples=${samples.size}, sampleRate=$sampleRate)"
}

/** Per-call speech-to-text options. */
data class TranscribeOptions(
  /** ISO-639-1 language code. `null` means auto-detect (setting `"auto"`). */
  val language: String? = null,
  /** Initial prompt built from the dictionary vocabulary. `null` when the vocabulary is empty. */
  val prompt: String? = null,
)

/** Context passed to the LLM cleaner. */
data class CleanupContext(
  /** Preferred spellings. Sent in `<vocabulary>` tags; omitted when empty. */
  val vocabulary: List<String> = emptyList(),
)

/** Converts speech to text (local whisper or a cloud provider). */
interface Transcriber {
  /**
   * @throws SttException on failure. [SttException.NoSpeech] means the engine
   *   heard nothing usable.
   */
  suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String
}

/** Optional LLM cleanup of the rules-processed transcript. */
interface Cleaner {
  /** @throws CleanupException on failure. */
  suspend fun clean(text: String, context: CleanupContext): String
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/** Speech-to-text failures. [message] is short, user-facing text (Rust `SttError` Display). */
sealed class SttException(message: String, cause: Throwable? = null) : Exception(message, cause) {
  class Unauthorized : SttException("The speech-to-text API key was rejected. Check it in Settings → API Keys.")

  class RateLimited :
    SttException("The speech-to-text provider is rate limiting requests. Try again in a moment.")

  class Server(val status: Int) :
    SttException("The speech-to-text provider had a server error (HTTP $status). Try again later.")

  class Http(val status: Int) : SttException("The speech-to-text request failed (HTTP $status).")

  class Network(cause: Throwable? = null) :
    SttException("Couldn't reach the speech-to-text provider. Check your internet connection.", cause)

  class Timeout(cause: Throwable? = null) : SttException("The speech-to-text request timed out.", cause)

  class NoSpeech : SttException("Didn't catch that. No speech was detected.")

  class MissingApiKey :
    SttException("No API key is set for the speech-to-text provider. Add one in Settings → API Keys.")

  class ModelNotInstalled :
    SttException("The speech model isn't downloaded yet. Download it in Settings → Transcription.")

  class ModelLoading : SttException("The speech model is still loading. Try again in a moment.")

  class InvalidResponse(cause: Throwable? = null) :
    SttException("The speech-to-text provider returned an unexpected response.", cause)

  /** Local engine failure. [detail] is shown to the user, so it must not contain transcript text. */
  class Engine(val detail: String, cause: Throwable? = null) :
    SttException("Local transcription failed: $detail", cause)

  companion object {
    /** Maps a non-success HTTP status to a typed error. */
    fun fromStatus(status: Int): SttException = when (status) {
      401, 403 -> Unauthorized()
      429 -> RateLimited()
      in 500..599 -> Server(status)
      else -> Http(status)
    }

    /** Timeout for interrupted I/O (OkHttp call/read timeouts), otherwise Network. */
    internal fun fromIo(e: IOException): SttException =
      if (e is InterruptedIOException) Timeout(e) else Network(e)
  }
}

/**
 * LLM cleanup failures. Every one of them makes the pipeline fall back to the
 * rules text, so insertion is never blocked. [message] is user-facing (Rust
 * `CleanupError` Display).
 */
sealed class CleanupException(message: String, cause: Throwable? = null) : Exception(message, cause) {
  class Truncated : CleanupException("The cleanup response was cut off, so the rules-based text was used.")

  class Timeout(cause: Throwable? = null) :
    CleanupException("Cleanup timed out, so the rules-based text was used.", cause)

  class Unauthorized : CleanupException("The cleanup API key was rejected. Check it in Settings → API Keys.")

  class RateLimited :
    CleanupException("The cleanup provider is rate limiting requests, so the rules-based text was used.")

  class Http(val status: Int) :
    CleanupException("The cleanup request failed (HTTP $status), so the rules-based text was used.")

  class Network(cause: Throwable? = null) :
    CleanupException("Couldn't reach the cleanup provider, so the rules-based text was used.", cause)

  class MissingApiKey :
    CleanupException("No API key is set for the cleanup provider. Add one in Settings → API Keys.")

  class EmptyResponse :
    CleanupException("The cleanup provider returned an empty response, so the rules-based text was used.")

  class InvalidResponse(cause: Throwable? = null) :
    CleanupException("The cleanup provider returned an unexpected response, so the rules-based text was used.", cause)

  class Rejected : CleanupException("The cleaned-up text didn't look right, so the rules-based text was used.")

  companion object {
    /** Maps a non-success HTTP status to a typed error. 5xx is [Http] (no separate server variant). */
    fun fromStatus(status: Int): CleanupException = when (status) {
      401, 403 -> Unauthorized()
      429 -> RateLimited()
      else -> Http(status)
    }

    /** Timeout for interrupted I/O (OkHttp call/read timeouts), otherwise Network. */
    internal fun fromIo(e: IOException): CleanupException =
      if (e is InterruptedIOException) Timeout(e) else Network(e)
  }
}

// ---------------------------------------------------------------------------
// Shared client plumbing
// ---------------------------------------------------------------------------

object Providers {
  const val DEFAULT_OPENAI_BASE_URL: String = "https://api.openai.com"
  const val DEFAULT_ANTHROPIC_BASE_URL: String = "https://api.anthropic.com"

  /**
   * Default `anthropic-version` header, confirmed against the Claude platform
   * docs. Override it with the `apiVersion` constructor parameter.
   */
  const val DEFAULT_ANTHROPIC_VERSION: String = "2026-10-21"

  const val TRANSCRIPTIONS_PATH: String = "/v1/audio/transcriptions"
  const val MESSAGES_PATH: String = "/v1/messages"
  const val CHAT_COMPLETIONS_PATH: String = "/v1/chat/completions"

  /** File name of the uploaded clip. */
  const val UPLOAD_FILE_NAME: String = "audio.wav"

  /** Placeholder printed instead of an API key. */
  const val REDACTED: String = "[redacted]"

  private const val BASE_STT_TIMEOUT_MS: Long = 15_000

  /**
   * Request timeout for a clip of [durationMs]: 15 s plus 1 s per started
   * 10 s of audio.
   */
  fun sttRequestTimeoutMs(durationMs: Long): Long {
    val tens = (durationMs.coerceAtLeast(0) + 9_999) / 10_000
    return BASE_STT_TIMEOUT_MS + tens * 1_000
  }

  /** `null` for `"auto"` or a blank language, otherwise the trimmed code. */
  fun languageCode(language: String?): String? {
    val trimmed = language?.trimRust() ?: return null
    return trimmed.takeUnless { it.isEmpty() || it.equals("auto", ignoreCase = true) }
  }

  /** STT options from settings: no language for `"auto"`, and no prompt when the vocabulary is empty. */
  fun transcribeOptions(settings: Settings): TranscribeOptions = TranscribeOptions(
    language = languageCode(settings.stt.language),
    prompt = Dictionary.vocabularyPrompt(settings.dictionary.vocabulary),
  )

  /** Cleanup context from settings. */
  fun cleanupContext(settings: Settings): CleanupContext =
    CleanupContext(vocabulary = settings.dictionary.vocabulary)

  /** Lenient about unknown keys only, like the serde response structs. */
  internal val JSON: Json = Json { ignoreUnknownKeys = true }

  internal val JSON_MEDIA_TYPE = "application/json".toMediaType()
  internal val WAV_MEDIA_TYPE = "audio/wav".toMediaType()
}

/** Visible ASCII plus space and tab: the bytes an HTTP header value may carry. */
private val HEADER_VALUE = Regex("""[\t\x20-\x7e]+""")

/**
 * The trimmed key, or `null` if it is blank or contains characters a header
 * can't carry (Rust `ClientConfig::key_header`).
 */
private fun usableKey(apiKey: String): String? =
  apiKey.trimRust().takeIf { HEADER_VALUE.matches(it) }

/** `{baseUrl}{path}` with exactly one `/` between them, or `null` if it isn't a valid URL. */
private fun joinUrl(baseUrl: String, path: String): HttpUrl? =
  "${baseUrl.trimEnd('/')}$path".toHttpUrlOrNull()

/** Status and (for 2xx only) body text of a finished call. */
private class HttpResult(val code: Int, val body: String) {
  val isSuccessful: Boolean get() = code in 200..299
}

/**
 * Runs [request] without blocking the caller. The body is read on OkHttp's
 * callback thread, so nothing is left open if the caller is cancelled.
 * Cancelling the coroutine cancels the call.
 *
 * @throws IOException on network failure or timeout.
 */
private suspend fun OkHttpClient.send(request: Request): HttpResult =
  suspendCancellableCoroutine { cont ->
    val call = newCall(request)
    cont.invokeOnCancellation { call.cancel() }
    call.enqueue(
      object : Callback {
        override fun onFailure(call: Call, e: IOException) {
          cont.resumeWithException(e)
        }

        override fun onResponse(call: Call, response: Response) {
          val result = try {
            response.use { HttpResult(it.code, if (it.isSuccessful) it.body.string() else "") }
          } catch (e: IOException) {
            cont.resumeWithException(e)
            return
          }
          cont.resume(result)
        }
      },
    )
  }

private fun <T> decode(deserializer: DeserializationStrategy<T>, body: String, onError: (Throwable) -> Exception): T =
  try {
    Providers.JSON.decodeFromString(deserializer, body)
  } catch (e: IllegalArgumentException) {
    // SerializationException is an IllegalArgumentException.
    throw onError(e)
  }

private fun JsonObject.toJsonBody(): RequestBody =
  // Bytes, not String.toRequestBody: the latter appends `; charset=utf-8`.
  toString().encodeToByteArray().toRequestBody(Providers.JSON_MEDIA_TYPE)

private val logger: Logger = Logger.getLogger(Providers::class.java.name)

// ---------------------------------------------------------------------------
// OpenAI speech-to-text
// ---------------------------------------------------------------------------

@Serializable
private class TranscriptionResponse(val text: String)

/**
 * OpenAI transcription client: `POST {baseUrl}/v1/audio/transcriptions`.
 *
 * The clip is uploaded as a 16-bit PCM WAV (`file` = `audio.wav`,
 * `audio/wav`) with the `model`, plus `language` (omitted for auto-detect)
 * and `prompt` (omitted when blank). The call timeout is
 * [Providers.sttRequestTimeoutMs] of the clip length.
 */
class OpenAiTranscriber(
  private val apiKey: String,
  val baseUrl: String,
  private val client: OkHttpClient,
  val model: String,
) : Transcriber {
  override suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String {
    val key = usableKey(apiKey) ?: throw SttException.MissingApiKey()
    val url = joinUrl(baseUrl, Providers.TRANSCRIPTIONS_PATH)
      ?: throw SttException.Network(IllegalArgumentException("invalid base URL"))
    val request = Request.Builder()
      .url(url)
      .header("Authorization", "Bearer $key")
      .post(form(clip, options))
      .build()

    // The whole-call timeout covers a slow upload and a long server-side
    // transcription; the read timeout must not cut it short.
    val timeoutMs = Providers.sttRequestTimeoutMs(clip.durationMs)
    val callClient = client.newBuilder()
      .callTimeout(timeoutMs, TimeUnit.MILLISECONDS)
      .readTimeout(timeoutMs, TimeUnit.MILLISECONDS)
      .build()
    val result = try {
      callClient.send(request)
    } catch (e: IOException) {
      throw SttException.fromIo(e)
    }
    if (!result.isSuccessful) {
      logger.warning("OpenAI transcription failed: HTTP ${result.code}")
      throw SttException.fromStatus(result.code)
    }
    return decode(TranscriptionResponse.serializer(), result.body) { SttException.InvalidResponse(it) }.text
  }

  private fun form(clip: AudioClip, options: TranscribeOptions): MultipartBody {
    val wav = WavEncoder.encode(clip.samples, clip.sampleRate)
    val builder = MultipartBody.Builder()
      .setType(MultipartBody.FORM)
      .addFormDataPart("file", Providers.UPLOAD_FILE_NAME, wav.toRequestBody(Providers.WAV_MEDIA_TYPE))
      .addFormDataPart("model", model)
    Providers.languageCode(options.language)?.let { builder.addFormDataPart("language", it) }
    options.prompt?.takeUnless { it.trimRust().isEmpty() }?.let { builder.addFormDataPart("prompt", it) }
    return builder.build()
  }

  override fun toString(): String =
    "OpenAiTranscriber(apiKey=${Providers.REDACTED}, baseUrl=$baseUrl, model=$model)"
}

// ---------------------------------------------------------------------------
// Anthropic cleanup
// ---------------------------------------------------------------------------

@Serializable
private class MessagesResponse(
  val content: List<ContentBlock> = emptyList(),
  @SerialName("stop_reason") val stopReason: String? = null,
)

@Serializable
private class ContentBlock(
  @SerialName("type") val kind: String,
  val text: String? = null,
)

/**
 * Anthropic Messages API cleanup client: `POST {baseUrl}/v1/messages`.
 *
 * Request: headers `x-api-key`, `anthropic-version`, `content-type:
 * application/json`; body `{model, max_tokens, system, messages: [user]}` with
 * [CleanupGuard.SYSTEM_PROMPT] and [CleanupGuard.userMessage]. Response: the
 * `text` of every `content[]` block with `type == "text"`, concatenated and
 * trimmed. `stop_reason` `max_tokens` is [CleanupException.Truncated] and
 * `refusal` is [CleanupException.Rejected].
 */
class AnthropicCleaner(
  private val apiKey: String,
  val baseUrl: String,
  private val client: OkHttpClient,
  val model: String,
  /** Sent as the `anthropic-version` header. */
  val apiVersion: String = Providers.DEFAULT_ANTHROPIC_VERSION,
) : Cleaner {
  override suspend fun clean(text: String, context: CleanupContext): String {
    val key = usableKey(apiKey) ?: throw CleanupException.MissingApiKey()
    val url = joinUrl(baseUrl, Providers.MESSAGES_PATH)
      ?: throw CleanupException.Network(IllegalArgumentException("invalid base URL"))
    val body = buildJsonObject {
      put("model", model)
      put("max_tokens", CleanupGuard.maxTokens(text))
      put("system", CleanupGuard.SYSTEM_PROMPT)
      putJsonArray("messages") {
        addJsonObject {
          put("role", "user")
          put("content", CleanupGuard.userMessage(text, context.vocabulary))
        }
      }
    }
    val request = Request.Builder()
      .url(url)
      .header("x-api-key", key)
      .header("anthropic-version", apiVersion)
      .post(body.toJsonBody())
      .build()

    val result = try {
      client.send(request)
    } catch (e: IOException) {
      throw CleanupException.fromIo(e)
    }
    if (!result.isSuccessful) {
      logger.warning("Anthropic cleanup failed: HTTP ${result.code}")
      throw CleanupException.fromStatus(result.code)
    }
    val response = decode(MessagesResponse.serializer(), result.body) { CleanupException.InvalidResponse(it) }
    when (response.stopReason) {
      "max_tokens" -> throw CleanupException.Truncated()
      "refusal" -> throw CleanupException.Rejected()
    }
    val cleaned = response.content
      .filter { it.kind == "text" }
      .mapNotNull { it.text }
      .joinToString("")
      .trimRust()
    if (cleaned.isEmpty()) throw CleanupException.EmptyResponse()
    return cleaned
  }

  override fun toString(): String =
    "AnthropicCleaner(apiKey=${Providers.REDACTED}, baseUrl=$baseUrl, model=$model, apiVersion=$apiVersion)"
}

// ---------------------------------------------------------------------------
// OpenAI cleanup
// ---------------------------------------------------------------------------

@Serializable
private class ChatResponse(val choices: List<Choice> = emptyList())

@Serializable
private class Choice(
  val message: ResponseMessage? = null,
  @SerialName("finish_reason") val finishReason: String? = null,
)

@Serializable
private class ResponseMessage(val content: String? = null)

/**
 * OpenAI Chat Completions cleanup client: `POST {baseUrl}/v1/chat/completions`.
 *
 * Request: `Authorization: Bearer`, body `{model, messages: [system, user]}`
 * with [CleanupGuard.SYSTEM_PROMPT] and [CleanupGuard.userMessage]. Response:
 * `choices[0].message.content`, trimmed. `finish_reason` `length` is
 * [CleanupException.Truncated], `content_filter` is
 * [CleanupException.Rejected], and anything other than `stop` is
 * [CleanupException.InvalidResponse].
 */
class OpenAiCleaner(
  private val apiKey: String,
  val baseUrl: String,
  private val client: OkHttpClient,
  val model: String,
) : Cleaner {
  override suspend fun clean(text: String, context: CleanupContext): String {
    val key = usableKey(apiKey) ?: throw CleanupException.MissingApiKey()
    val url = joinUrl(baseUrl, Providers.CHAT_COMPLETIONS_PATH)
      ?: throw CleanupException.Network(IllegalArgumentException("invalid base URL"))
    val body = buildJsonObject {
      put("model", model)
      putJsonArray("messages") {
        addJsonObject {
          put("role", "system")
          put("content", CleanupGuard.SYSTEM_PROMPT)
        }
        addJsonObject {
          put("role", "user")
          put("content", CleanupGuard.userMessage(text, context.vocabulary))
        }
      }
    }
    val request = Request.Builder()
      .url(url)
      .header("Authorization", "Bearer $key")
      .post(body.toJsonBody())
      .build()

    val result = try {
      client.send(request)
    } catch (e: IOException) {
      throw CleanupException.fromIo(e)
    }
    if (!result.isSuccessful) {
      logger.warning("OpenAI cleanup failed: HTTP ${result.code}")
      throw CleanupException.fromStatus(result.code)
    }
    val response = decode(ChatResponse.serializer(), result.body) { CleanupException.InvalidResponse(it) }
    val choice = response.choices.firstOrNull()
      ?: throw CleanupException.InvalidResponse(IllegalStateException("no choices"))
    when (choice.finishReason) {
      "stop" -> {}
      "length" -> throw CleanupException.Truncated()
      "content_filter" -> throw CleanupException.Rejected()
      else -> throw CleanupException.InvalidResponse(
        IllegalStateException("finish_reason ${choice.finishReason ?: "null"}"),
      )
    }
    val content = choice.message?.content.orEmpty().trimRust()
    if (content.isEmpty()) throw CleanupException.EmptyResponse()
    return content
  }

  override fun toString(): String =
    "OpenAiCleaner(apiKey=${Providers.REDACTED}, baseUrl=$baseUrl, model=$model)"
}

// ---------------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------------

/** API keys read from the keystore at call time. */
data class ApiKeys(
  val openai: String? = null,
  val anthropic: String? = null,
) {
  override fun toString(): String =
    "ApiKeys(openai=${openai?.let { Providers.REDACTED }}, anthropic=${anthropic?.let { Providers.REDACTED }})"
}

/** Where the providers live, and the `anthropic-version` header override. */
data class Endpoints(
  val openaiBaseUrl: String = Providers.DEFAULT_OPENAI_BASE_URL,
  val anthropicBaseUrl: String = Providers.DEFAULT_ANTHROPIC_BASE_URL,
  /** Overrides [Providers.DEFAULT_ANTHROPIC_VERSION] when set. */
  val anthropicVersion: String? = null,
)

/** Builds the cloud [Transcriber] and [Cleaner] selected by [Settings]. */
class ProviderFactory(
  private val client: OkHttpClient,
  private val keys: ApiKeys,
  private val endpoints: Endpoints = Endpoints(),
) {
  /**
   * The cloud transcriber for `stt.engine = "cloud"`, or `null` for the local
   * engine (local whisper lives in `:whisper`).
   *
   * @throws SttException.MissingApiKey if the OpenAI key is unset or blank.
   */
  fun transcriber(settings: Settings): Transcriber? {
    if (settings.stt.engine != SttEngine.CLOUD) return null
    val key = present(keys.openai) ?: throw SttException.MissingApiKey()
    return OpenAiTranscriber(key, endpoints.openaiBaseUrl, client, settings.stt.cloudModel)
  }

  /**
   * The LLM cleaner for `cleanup.mode = "llm"`, or `null` for `raw`/`rules`.
   *
   * @throws CleanupException.MissingApiKey if the selected provider's key is unset or blank.
   */
  fun cleaner(settings: Settings): Cleaner? {
    if (settings.cleanup.mode != CleanupMode.LLM) return null
    val model = settings.cleanup.model
    return when (settings.cleanup.provider) {
      CleanupProvider.ANTHROPIC -> {
        val key = present(keys.anthropic) ?: throw CleanupException.MissingApiKey()
        AnthropicCleaner(
          key,
          endpoints.anthropicBaseUrl,
          client,
          model,
          endpoints.anthropicVersion ?: Providers.DEFAULT_ANTHROPIC_VERSION,
        )
      }
      CleanupProvider.OPENAI -> {
        val key = present(keys.openai) ?: throw CleanupException.MissingApiKey()
        OpenAiCleaner(key, endpoints.openaiBaseUrl, client, model)
      }
    }
  }

  /** Never prints the keys. */
  override fun toString(): String = "ProviderFactory(keys=$keys, endpoints=$endpoints)"

  private fun present(key: String?): String? = key?.trimRust()?.takeIf { it.isNotEmpty() }
}
