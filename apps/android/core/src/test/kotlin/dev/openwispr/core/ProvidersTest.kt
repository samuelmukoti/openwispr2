package dev.openwispr.core

import java.util.concurrent.TimeUnit
import kotlin.math.PI
import kotlin.math.sin
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import mockwebserver3.RecordedRequest
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.MultipartReader
import okhttp3.OkHttpClient
import okio.Buffer
import okio.ByteString
import org.junit.jupiter.api.AfterEach
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertInstanceOf
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.BeforeEach
import org.junit.jupiter.api.Test
import org.junit.jupiter.api.fail
import org.junit.jupiter.params.ParameterizedTest
import org.junit.jupiter.params.provider.ValueSource

/**
 * MockWebServer tests of the OkHttp provider clients. Mirrors the wiremock
 * tests of `crates/openwispr-core/tests/providers_http.rs` and the provider unit
 * tests in `src/providers/`.
 */
class ProvidersTest {
  private lateinit var server: MockWebServer
  private lateinit var baseUrl: String
  private val client = OkHttpClient()

  /** 1 s of a 440 Hz tone. */
  private val clip = AudioClip(FloatArray(AudioDsp.SAMPLE_RATE) { 0.5f * sin(2 * PI * 440 * it / AudioDsp.SAMPLE_RATE).toFloat() })

  @BeforeEach
  fun setUp() {
    server = MockWebServer()
    server.start()
    // Trailing slash on purpose: the clients must not produce `//v1/...`.
    baseUrl = server.url("/").toString()
  }

  @AfterEach
  fun tearDown() {
    server.close()
  }

  // --- helpers -------------------------------------------------------------

  private fun respond(code: Int, body: String = "") {
    server.enqueue(
      MockResponse.Builder()
        .code(code)
        .addHeader("Content-Type", "application/json")
        .body(body)
        .build(),
    )
  }

  private fun transcriber(key: String = "sk-test", model: String = "gpt-4o-mini-transcribe") =
    OpenAiTranscriber(key, baseUrl, client, model)

  private fun anthropic(key: String = "sk-ant-test", apiVersion: String = Providers.DEFAULT_ANTHROPIC_VERSION) =
    AnthropicCleaner(key, baseUrl, client, "claude-haiku-5-5", apiVersion)

  private fun openAiCleaner(key: String = "sk-test") = OpenAiCleaner(key, baseUrl, client, "gpt-6-luna")

  private fun anthropicReply(text: String, stopReason: String = "end_turn") =
    """{"content":[{"type":"text","text":${Json.encodeToString(String.serializer(), text)}}],"stop_reason":"$stopReason"}"""

  private fun openAiReply(content: String?, finishReason: String? = "stop"): String {
    val c = content?.let { Json.encodeToString(String.serializer(), it) } ?: "null"
    val f = finishReason?.let { "\"$it\"" } ?: "null"
    return """{"choices":[{"message":{"role":"assistant","content":$c},"finish_reason":$f}]}"""
  }

  private fun RecordedRequest.json(): JsonObject = Json.parseToJsonElement(body!!.utf8()).jsonObject

  private class FormPart(val disposition: String, val contentType: String?, val body: ByteString) {
    val name: String get() = Regex("""\bname="([^"]*)"""").find(disposition)!!.groupValues[1]
  }

  private fun RecordedRequest.formParts(): List<FormPart> {
    val boundary = headers["Content-Type"]!!.toMediaType().parameter("boundary")!!
    return MultipartReader(Buffer().write(body!!), boundary).use { reader ->
      generateSequence { reader.nextPart() }.map { part ->
        part.use { FormPart(it.headers["Content-Disposition"]!!, it.headers["Content-Type"], it.body.readByteString()) }
      }.toList()
    }
  }

  private suspend inline fun <reified T : Throwable> expectThrows(block: suspend () -> Unit): T {
    try {
      block()
    } catch (e: Throwable) {
      return assertInstanceOf(T::class.java, e)
    }
    fail("expected ${T::class.java.simpleName}")
  }

  // --- pure helpers ----------------------------------------------------------

  @Test
  fun sttTimeoutGrowsOneSecondPerTenSecondsOfAudio() {
    assertEquals(15_000, Providers.sttRequestTimeoutMs(0))
    assertEquals(16_000, Providers.sttRequestTimeoutMs(1))
    assertEquals(16_000, Providers.sttRequestTimeoutMs(10_000))
    assertEquals(17_000, Providers.sttRequestTimeoutMs(10_001))
    assertEquals(45_000, Providers.sttRequestTimeoutMs(300_000))
  }

  @Test
  fun languageCodeHandlesAutoAndBlank() {
    assertNull(Providers.languageCode("auto"))
    assertNull(Providers.languageCode("AUTO"))
    assertNull(Providers.languageCode(" "))
    assertNull(Providers.languageCode(null))
    assertEquals("de", Providers.languageCode(" de "))
  }

  @Test
  fun transcribeOptionsFromSettings() {
    assertEquals(TranscribeOptions(language = "en", prompt = null), Providers.transcribeOptions(Settings()))
    val vocabulary = listOf("OpenWispr", " ", "Tauri")
    val settings = Settings(stt = SttSettings(language = "auto"), dictionary = DictionarySettings(vocabulary = vocabulary))
    val options = Providers.transcribeOptions(settings)
    assertNull(options.language)
    assertEquals("OpenWispr, Tauri", options.prompt)
    assertEquals(vocabulary, Providers.cleanupContext(settings).vocabulary)
  }

  @Test
  fun toStringRedactsKeys() {
    val texts = listOf(
      OpenAiTranscriber("sk-secret", baseUrl, client, "gpt-4o-mini-transcribe").toString(),
      AnthropicCleaner("sk-ant-secret", baseUrl, client, "claude-haiku-5-5").toString(),
      OpenAiCleaner("sk-secret", baseUrl, client, "gpt-6-luna").toString(),
      ApiKeys(openai = "sk-secret", anthropic = "sk-ant-secret").toString(),
      ProviderFactory(client, ApiKeys(openai = "sk-secret", anthropic = "sk-ant-secret")).toString(),
    )
    for (text in texts) {
      assertFalse(text.contains("secret"), text)
      assertTrue(text.contains(Providers.REDACTED), text)
    }
    assertTrue(texts[0].contains("gpt-4o-mini-transcribe"))
    assertTrue(texts[1].contains(Providers.DEFAULT_ANTHROPIC_VERSION))
    assertFalse(ApiKeys().toString().contains(Providers.REDACTED))
  }

  // --- OpenAI transcription --------------------------------------------------

  @Test
  fun transcriberSendsMultipartFieldsAndHeaders() = runTest {
    respond(200, """{"text":"The quick brown fox.","usage":{"type":"tokens"}}""")

    val text = transcriber().transcribe(clip, TranscribeOptions(language = "en", prompt = "OpenWispr, Tauri"))

    assertEquals("The quick brown fox.", text)
    val request = server.takeRequest()
    assertEquals("POST", request.method)
    assertEquals(Providers.TRANSCRIPTIONS_PATH, request.url.encodedPath)
    assertEquals("Bearer sk-test", request.headers["Authorization"])
    assertTrue(request.headers["Content-Type"]!!.startsWith("multipart/form-data; boundary="))

    val parts = request.formParts()
    assertEquals(listOf("file", "model", "language", "prompt"), parts.map { it.name })
    val file = parts[0]
    assertTrue(file.disposition.contains("""filename="audio.wav""""), file.disposition)
    assertEquals("audio/wav", file.contentType)
    assertEquals(WavEncoder.HEADER_LEN + clip.samples.size * 2, file.body.size)
    assertEquals("RIFF", file.body.substring(0, 4).utf8())
    assertEquals(ByteString.of(*WavEncoder.encode(clip.samples)), file.body)
    assertEquals("gpt-4o-mini-transcribe", parts[1].body.utf8())
    assertEquals("en", parts[2].body.utf8())
    assertEquals("OpenWispr, Tauri", parts[3].body.utf8())
  }

  @Test
  fun transcriberOmitsLanguageForAutoAndPromptForEmptyVocabulary() = runTest {
    respond(200, """{"text":"hi"}""")
    respond(200, """{"text":"hi"}""")

    val settings = Settings(stt = SttSettings(language = "auto"), dictionary = DictionarySettings(vocabulary = listOf(" ")))
    transcriber().transcribe(clip, Providers.transcribeOptions(settings))
    transcriber().transcribe(clip, TranscribeOptions(language = "  ", prompt = " \t"))

    assertEquals(listOf("file", "model"), server.takeRequest().formParts().map { it.name })
    assertEquals(listOf("file", "model"), server.takeRequest().formParts().map { it.name })
  }

  @Test
  fun transcriberTrimsTheKeyAndRejectsUnusableKeysWithoutARequest() = runTest {
    respond(200, """{"text":"hi"}""")
    transcriber(key = "  sk-test \n").transcribe(clip, TranscribeOptions())
    assertEquals("Bearer sk-test", server.takeRequest().headers["Authorization"])

    for (key in listOf("", "   ", "sk\nbad", "sk-é")) {
      expectThrows<SttException.MissingApiKey> { transcriber(key = key).transcribe(clip, TranscribeOptions()) }
    }
    assertEquals(1, server.requestCount)
  }

  @ParameterizedTest
  @ValueSource(ints = [400, 401, 403, 404, 429, 500, 502, 503])
  fun transcriberMapsStatusToTypedErrors(status: Int) = runTest {
    respond(status, """{"error":{"message":"upstream secret detail"}}""")

    val error = expectThrows<SttException> { transcriber().transcribe(clip, TranscribeOptions()) }

    when (status) {
      401, 403 -> assertInstanceOf(SttException.Unauthorized::class.java, error)
      429 -> assertInstanceOf(SttException.RateLimited::class.java, error)
      in 500..599 -> assertEquals(status, assertInstanceOf(SttException.Server::class.java, error).status)
      else -> assertEquals(status, assertInstanceOf(SttException.Http::class.java, error).status)
    }
    val message = error.message!!
    assertFalse(message.contains("upstream secret detail"), message)
    assertFalse(message.contains("sk-test"), message)
    if (status == 401) assertTrue(message.contains("API key"), message)
  }

  @Test
  fun transcriberRejectsMalformedResponses() = runTest {
    respond(200, "not json")
    respond(200, """{"text":null}""")
    respond(200, """{"text":42}""")
    repeat(3) {
      expectThrows<SttException.InvalidResponse> { transcriber().transcribe(clip, TranscribeOptions()) }
    }
  }

  @Test
  fun transcriberMapsConnectionFailureToNetwork() = runTest {
    server.close()
    val error = expectThrows<SttException.Network> { transcriber().transcribe(clip, TranscribeOptions()) }
    assertTrue(error.message!!.contains("internet connection"))
  }

  // --- Anthropic cleanup -----------------------------------------------------

  @Test
  fun anthropicSendsHeadersAndBody() = runTest {
    respond(200, anthropicReply("So I think we should go."))
    val input = "so I think we should go"

    val cleaned = anthropic().clean(input, CleanupContext(listOf("OpenWispr", " ", "Tauri")))

    assertEquals("So I think we should go.", cleaned)
    val request = server.takeRequest()
    assertEquals("POST", request.method)
    assertEquals(Providers.MESSAGES_PATH, request.url.encodedPath)
    assertEquals("sk-ant-test", request.headers["x-api-key"])
    assertEquals("2026-10-21", request.headers["anthropic-version"])
    assertEquals("application/json", request.headers["Content-Type"])
    assertNull(request.headers["Authorization"])

    val body = request.json()
    assertEquals("claude-haiku-5-5", body["model"]!!.jsonPrimitive.content)
    assertEquals(CleanupGuard.maxTokens(input), body["max_tokens"]!!.jsonPrimitive.int)
    assertEquals(CleanupGuard.SYSTEM_PROMPT, body["system"]!!.jsonPrimitive.content)
    val messages = body["messages"]!!.jsonArray
    assertEquals(1, messages.size)
    assertEquals("user", messages[0].jsonObject["role"]!!.jsonPrimitive.content)
    assertEquals(
      "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>$input</transcript>",
      messages[0].jsonObject["content"]!!.jsonPrimitive.content,
    )
  }

  @Test
  fun anthropicOmitsVocabularyWhenEmptyAndHonorsVersionOverride() = runTest {
    respond(200, anthropicReply("Hello."))

    anthropic(apiVersion = "2027-01-01").clean("hello", CleanupContext(listOf("", "  ")))

    val request = server.takeRequest()
    assertEquals("2027-01-01", request.headers["anthropic-version"])
    val content = request.json()["messages"]!!.jsonArray[0].jsonObject["content"]!!.jsonPrimitive.content
    assertEquals("<transcript>hello</transcript>", content)
  }

  @Test
  fun anthropicConcatenatesTextBlocksOnly() = runTest {
    respond(
      200,
      """{"content":[{"type":"thinking","thinking":"x"},{"type":"text","text":" So I think "},""" +
        """{"type":"tool_use","id":"t"},{"type":"text","text":"we should go. "}],"stop_reason":"end_turn"}""",
    )
    assertEquals("So I think we should go.", anthropic().clean("so i think we should go", CleanupContext()))
  }

  @Test
  fun anthropicTruncationRefusalAndEmptyResponses() = runTest {
    respond(200, anthropicReply("So I think", stopReason = "max_tokens"))
    expectThrows<CleanupException.Truncated> { anthropic().clean("so i think we should go", CleanupContext()) }

    respond(200, anthropicReply("I can't help with that.", stopReason = "refusal"))
    expectThrows<CleanupException.Rejected> { anthropic().clean("hello", CleanupContext()) }

    respond(200, anthropicReply("  \n "))
    expectThrows<CleanupException.EmptyResponse> { anthropic().clean("hello", CleanupContext()) }

    respond(200, """{"content":[],"stop_reason":"end_turn"}""")
    expectThrows<CleanupException.EmptyResponse> { anthropic().clean("hello", CleanupContext()) }

    respond(200, """{"content":[{"text":"no type"}]}""")
    expectThrows<CleanupException.InvalidResponse> { anthropic().clean("hello", CleanupContext()) }
  }

  @ParameterizedTest
  @ValueSource(ints = [400, 401, 403, 429, 500, 529])
  fun cleanersMapStatusToTypedErrors(status: Int) = runTest {
    respond(status, """{"error":{"message":"upstream secret detail"}}""")
    respond(status, """{"error":{"message":"upstream secret detail"}}""")

    val errors = listOf(
      expectThrows<CleanupException> { anthropic().clean("hello", CleanupContext()) },
      expectThrows<CleanupException> { openAiCleaner().clean("hello", CleanupContext()) },
    )

    for (error in errors) {
      when (status) {
        401, 403 -> assertInstanceOf(CleanupException.Unauthorized::class.java, error)
        429 -> assertInstanceOf(CleanupException.RateLimited::class.java, error)
        // Cleanup has no separate server variant: 5xx is Http.
        else -> assertEquals(status, assertInstanceOf(CleanupException.Http::class.java, error).status)
      }
      assertFalse(error.message!!.contains("upstream secret detail"))
    }
  }

  @Test
  fun cleanersRejectUnusableKeysWithoutARequest() = runTest {
    expectThrows<CleanupException.MissingApiKey> { anthropic(key = " ").clean("hello", CleanupContext()) }
    expectThrows<CleanupException.MissingApiKey> { openAiCleaner(key = "").clean("hello", CleanupContext()) }
    expectThrows<CleanupException.MissingApiKey> { openAiCleaner(key = "a\rb").clean("hello", CleanupContext()) }
    assertEquals(0, server.requestCount)
  }

  @Test
  fun cleanerCallTimeoutMapsToTimeout() = runTest {
    server.enqueue(
      MockResponse.Builder()
        .code(200)
        .body(anthropicReply("Hello."))
        .headersDelay(2, TimeUnit.SECONDS)
        .build(),
    )
    val impatient = client.newBuilder().callTimeout(200, TimeUnit.MILLISECONDS).build()
    val cleaner = AnthropicCleaner("sk-ant-test", baseUrl, impatient, "claude-haiku-5-5")

    expectThrows<CleanupException.Timeout> { cleaner.clean("hello", CleanupContext()) }
  }

  @Test
  fun cleanerMapsConnectionFailureToNetwork() = runTest {
    server.close()
    expectThrows<CleanupException.Network> { openAiCleaner().clean("hello", CleanupContext()) }
  }

  // --- OpenAI cleanup --------------------------------------------------------

  @Test
  fun openAiCleanerSendsSystemAndUserMessages() = runTest {
    respond(200, openAiReply(" So I think we should go. "))
    val input = "so I think we should go"

    val cleaned = openAiCleaner().clean(input, CleanupContext(listOf("OpenWispr")))

    assertEquals("So I think we should go.", cleaned)
    val request = server.takeRequest()
    assertEquals(Providers.CHAT_COMPLETIONS_PATH, request.url.encodedPath)
    assertEquals("Bearer sk-test", request.headers["Authorization"])
    assertEquals("application/json", request.headers["Content-Type"])
    val body = request.json()
    assertEquals("gpt-6-luna", body["model"]!!.jsonPrimitive.content)
    val messages = body["messages"]!!.jsonArray.map { it.jsonObject }
    assertEquals(listOf("system", "user"), messages.map { it["role"]!!.jsonPrimitive.content })
    assertEquals(CleanupGuard.SYSTEM_PROMPT, messages[0]["content"]!!.jsonPrimitive.content)
    assertEquals(
      "<vocabulary>OpenWispr</vocabulary>\n<transcript>$input</transcript>",
      messages[1]["content"]!!.jsonPrimitive.content,
    )
  }

  @Test
  fun openAiCleanerOmitsVocabularyWhenEmpty() = runTest {
    respond(200, openAiReply("Hello."))
    openAiCleaner().clean("hello", CleanupContext())
    val messages = server.takeRequest().json()["messages"]!!.jsonArray
    assertEquals("<transcript>hello</transcript>", messages[1].jsonObject["content"]!!.jsonPrimitive.content)
  }

  @Test
  fun openAiCleanerTruncationFilterAndInvalidResponses() = runTest {
    respond(200, openAiReply("So I think", finishReason = "length"))
    expectThrows<CleanupException.Truncated> { openAiCleaner().clean("so i think we should go", CleanupContext()) }

    respond(200, openAiReply("", finishReason = "content_filter"))
    expectThrows<CleanupException.Rejected> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, openAiReply("Hello.", finishReason = null))
    expectThrows<CleanupException.InvalidResponse> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, openAiReply("Hello.", finishReason = "tool_calls"))
    expectThrows<CleanupException.InvalidResponse> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, """{"choices":[]}""")
    expectThrows<CleanupException.InvalidResponse> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, "<html>")
    expectThrows<CleanupException.InvalidResponse> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, openAiReply(null))
    expectThrows<CleanupException.EmptyResponse> { openAiCleaner().clean("hello", CleanupContext()) }

    respond(200, openAiReply(" \n"))
    expectThrows<CleanupException.EmptyResponse> { openAiCleaner().clean("hello", CleanupContext()) }
  }

  // --- factory ---------------------------------------------------------------

  private val allKeys = ApiKeys(openai = "sk-openai", anthropic = "sk-ant")

  @Test
  fun factoryBuildsCloudTranscriberOnlyForCloudEngine() {
    assertNull(ProviderFactory(client, allKeys).transcriber(Settings()))

    val cloud = Settings(stt = SttSettings(engine = SttEngine.CLOUD))
    val transcriber = assertInstanceOf(OpenAiTranscriber::class.java, ProviderFactory(client, allKeys).transcriber(cloud))
    assertEquals(Providers.DEFAULT_OPENAI_BASE_URL, transcriber.baseUrl)
    assertEquals(Settings.DEFAULT_CLOUD_STT_MODEL, transcriber.model)
    try {
      ProviderFactory(client, ApiKeys(openai = "   ")).transcriber(cloud)
      fail("expected MissingApiKey")
    } catch (_: SttException.MissingApiKey) {
    }
  }

  @Test
  fun factoryBuildsCleanerOnlyInLlmModeWithMatchingKey() {
    assertNull(ProviderFactory(client, allKeys).cleaner(Settings()))
    assertNull(ProviderFactory(client, allKeys).cleaner(Settings(cleanup = CleanupSettings(mode = CleanupMode.RAW))))

    val llm = Settings(cleanup = CleanupSettings(mode = CleanupMode.LLM))
    val endpoints = Endpoints(anthropicBaseUrl = baseUrl, anthropicVersion = "2027-01-01")
    val anthropic = assertInstanceOf(AnthropicCleaner::class.java, ProviderFactory(client, allKeys, endpoints).cleaner(llm))
    assertEquals(Settings.DEFAULT_ANTHROPIC_MODEL, anthropic.model)
    assertEquals("2027-01-01", anthropic.apiVersion)
    assertEquals(baseUrl, anthropic.baseUrl)

    val openAiOnly = ApiKeys(openai = "sk")
    try {
      ProviderFactory(client, openAiOnly).cleaner(llm)
      fail("expected MissingApiKey")
    } catch (_: CleanupException.MissingApiKey) {
    }
    val openAiLlm = llm.copy(cleanup = llm.cleanup.copy(provider = CleanupProvider.OPENAI))
    val openAi = assertInstanceOf(OpenAiCleaner::class.java, ProviderFactory(client, openAiOnly).cleaner(openAiLlm))
    assertEquals(Settings.DEFAULT_OPENAI_MODEL, openAi.model)
    try {
      ProviderFactory(client, ApiKeys()).cleaner(openAiLlm)
      fail("expected MissingApiKey")
    } catch (_: CleanupException.MissingApiKey) {
    }
  }
}
