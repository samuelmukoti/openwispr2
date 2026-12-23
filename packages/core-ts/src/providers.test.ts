import { afterEach, describe, expect, it, vi } from "vitest";
import {
  AnthropicCleaner,
  CLEANUP_PROMPT,
  DEFAULT_ANTHROPIC_VERSION,
  DEFAULT_CLEANUP_TIMEOUT_MS,
  DEFAULT_STT_TIMEOUT_MS,
  OpenAiCleaner,
  OpenAiTranscriber,
  ProviderError,
  type ProviderErrorKind,
  languageCode,
  maxTokens,
  sttRequestTimeoutMs,
} from "./index";

// Same matrix as crates/openwispr-core/tests/providers_http.rs, with an
// injected fetch instead of a mock server.

const KEY = "sk-test-SECRET-123";
const BASE = "http://provider.test";

interface Call {
  request: Request;
  /** `this` inside fetch: must be undefined (browsers need an unbound call). */
  thisArg: unknown;
  signal: AbortSignal | undefined;
}

type Responder = (request: Request, signal: AbortSignal | undefined) => Response | Promise<Response>;

/** A fetch that records every request and answers with `respond`. */
function fakeFetch(respond: Responder) {
  const calls: Call[] = [];
  const fetch = async function (this: unknown, input: RequestInfo | URL, init?: RequestInit) {
    const request = new Request(input, init);
    const signal = init?.signal ?? undefined;
    calls.push({ request, thisArg: this, signal });
    return respond(request, signal);
  } as typeof globalThis.fetch;
  return { fetch, calls };
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function only(calls: Call[]): Request {
  expect(calls).toHaveLength(1);
  return calls[0]!.request;
}

/** Waits for `signal` to abort and rejects with its reason, like a real fetch. */
function hang(_request: Request, signal: AbortSignal | undefined): Promise<Response> {
  return new Promise((_resolve, reject) => {
    signal?.addEventListener("abort", () => reject(signal.reason));
  });
}

/** Asserts a ProviderError of `kind` whose message leaks no key or upstream body. */
async function expectProviderError(
  promise: Promise<unknown>,
  kind: ProviderErrorKind,
  status?: number,
): Promise<ProviderError> {
  const err = await promise.then(
    () => {
      throw new Error(`expected a ProviderError of kind ${kind}`);
    },
    (e: unknown) => e,
  );
  expect(err).toBeInstanceOf(ProviderError);
  const providerError = err as ProviderError;
  expect(providerError.kind).toBe(kind);
  if (status !== undefined) expect(providerError.status).toBe(status);
  expect(providerError.message).not.toContain(KEY);
  expect(providerError.message).not.toContain("upstream-detail");
  expect(JSON.stringify(providerError)).not.toContain(KEY);
  return providerError;
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

// ---------------------------------------------------------------------------
// OpenAI STT

const STT_PATH = "/v1/audio/transcriptions";

function audio(type = "audio/webm"): Blob {
  return new Blob([new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4])], { type });
}

function stt(fetch: typeof globalThis.fetch, overrides: { apiKey?: string; model?: string } = {}) {
  return new OpenAiTranscriber({
    apiKey: overrides.apiKey ?? KEY,
    baseUrl: BASE,
    fetch,
    model: overrides.model ?? "gpt-4o-mini-transcribe",
  });
}

describe("OpenAiTranscriber", () => {
  it("sends multipart fields and bearer auth", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hello open whisper" }));
    const text = await stt(fetch).transcribe(audio(), "audio.webm", {
      language: "de",
      prompt: "OpenWispr, Tauri",
    });
    expect(text).toBe("hello open whisper");

    const req = only(calls);
    expect(req.method).toBe("POST");
    expect(req.url).toBe(`${BASE}${STT_PATH}`);
    expect(req.headers.get("authorization")).toBe(`Bearer ${KEY}`);
    expect(req.headers.get("content-type")).toMatch(/^multipart\/form-data; boundary=/);

    const form = await req.formData();
    const file = form.get("file") as File;
    expect(file.name).toBe("audio.webm");
    expect(file.type).toBe("audio/webm");
    expect(new Uint8Array(await file.arrayBuffer())).toEqual(
      new Uint8Array(await audio().arrayBuffer()),
    );
    expect(form.get("model")).toBe("gpt-4o-mini-transcribe");
    expect(form.get("language")).toBe("de");
    expect(form.get("prompt")).toBe("OpenWispr, Tauri");
    expect([...form.keys()]).toEqual(["file", "model", "language", "prompt"]);
  });

  it.each([
    ["audio.webm", "audio/webm"],
    ["audio.mp4", "audio/mp4"],
    ["audio.ogg", "audio/ogg"],
    ["recording.wav", "audio/wav"],
  ])("forwards the original filename %s", async (filename, type) => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch).transcribe(audio(type), filename);
    const file = (await only(calls).formData()).get("file") as File;
    expect(file.name).toBe(filename);
    expect(file.type).toBe(type);
  });

  it.each([
    {},
    { language: "auto", prompt: "  " },
    { language: " AUTO ", prompt: "" },
    { language: " ", prompt: "\n\t" },
  ])("omits language for auto and prompt when the vocabulary is empty: %j", async (opts) => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch, { model: "whisper-1" }).transcribe(audio(), "audio.webm", opts);
    const form = await only(calls).formData();
    expect(form.has("language")).toBe(false);
    expect(form.has("prompt")).toBe(false);
    expect(form.get("model")).toBe("whisper-1");
  });

  it("trims the language code", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch).transcribe(audio(), "audio.webm", { language: " de " });
    expect((await only(calls).formData()).get("language")).toBe("de");
  });

  it.each([
    [401, "unauthorized"],
    [403, "unauthorized"],
    [429, "rate_limited"],
    [500, "server"],
    [503, "server"],
    [400, "http"],
  ] as const)("maps HTTP %i to %s", async (status, kind) => {
    const { fetch } = fakeFetch(() => json({ error: { message: "upstream-detail" } }, status));
    const err = await expectProviderError(
      stt(fetch).transcribe(audio(), "audio.webm"),
      kind,
      status,
    );
    expect(err.service).toBe("stt");
  });

  it("uses user-facing messages", async () => {
    const { fetch } = fakeFetch(() => json({}, 401));
    const err = await expectProviderError(stt(fetch).transcribe(audio(), "a.webm"), "unauthorized");
    expect(err.message).toContain("API key");
    expect(err.name).toBe("ProviderError");
    expect(err).toBeInstanceOf(Error);
  });

  it.each([
    ["not json", () => new Response("not json", { status: 200 })],
    ["a non-string text", () => json({ text: 5 })],
    ["a missing text", () => json({ transcript: "hi" })],
    ["an array", () => json(["hi"])],
  ])("treats %s as invalid_response", async (_label, respond) => {
    const { fetch } = fakeFetch(respond);
    await expectProviderError(stt(fetch).transcribe(audio(), "audio.webm"), "invalid_response");
  });

  it.each(["", " ", "bad\nkey"])("sends nothing without a usable key (%j)", async (apiKey) => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await expectProviderError(
      stt(fetch, { apiKey }).transcribe(audio(), "audio.webm"),
      "missing_api_key",
    );
    expect(calls).toHaveLength(0);
  });

  it("trims the key", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch, { apiKey: ` ${KEY} ` }).transcribe(audio(), "audio.webm");
    expect(only(calls).headers.get("authorization")).toBe(`Bearer ${KEY}`);
  });

  it("maps an unreachable host to network", async () => {
    const { fetch } = fakeFetch(() => {
      throw new TypeError(`fetch failed (Bearer ${KEY}) upstream-detail`, {
        cause: new Error("connect ECONNREFUSED"),
      });
    });
    await expectProviderError(stt(fetch).transcribe(audio(), "audio.webm"), "network");
  });

  it("times out with AbortSignal.timeout", async () => {
    const timeout = vi.spyOn(AbortSignal, "timeout");
    const { fetch, calls } = fakeFetch(hang);
    const client = new OpenAiTranscriber({ apiKey: KEY, baseUrl: BASE, fetch, model: "m", timeoutMs: 20 });
    await expectProviderError(client.transcribe(audio(), "audio.webm"), "timeout");
    expect(timeout).toHaveBeenCalledWith(20);
    expect(calls[0]!.signal?.aborted).toBe(true);
  });

  it("times out while reading the body", async () => {
    const stalled = new Response(new ReadableStream({ start() {} }), { status: 200 });
    vi.spyOn(stalled, "json").mockRejectedValue(new DOMException("timed out", "TimeoutError"));
    const { fetch } = fakeFetch(() => stalled);
    await expectProviderError(stt(fetch).transcribe(audio(), "audio.webm"), "timeout");
  });

  it("defaults the timeout to the 300 s recording budget", async () => {
    const timeout = vi.spyOn(AbortSignal, "timeout");
    const { fetch } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch).transcribe(audio(), "audio.webm");
    expect(timeout).toHaveBeenCalledWith(DEFAULT_STT_TIMEOUT_MS);
    expect(DEFAULT_STT_TIMEOUT_MS).toBe(45_000);
  });

  it("grows the timeout one second per started ten seconds of audio", () => {
    expect(sttRequestTimeoutMs(0)).toBe(15_000);
    expect(sttRequestTimeoutMs(1)).toBe(16_000);
    expect(sttRequestTimeoutMs(10_000)).toBe(16_000);
    expect(sttRequestTimeoutMs(10_001)).toBe(17_000);
    expect(sttRequestTimeoutMs(300_000)).toBe(45_000);
  });

  it("joins the base URL with one slash", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    const client = new OpenAiTranscriber({ apiKey: KEY, baseUrl: `${BASE}//`, fetch, model: "m" });
    await client.transcribe(audio(), "audio.webm");
    expect(only(calls).url).toBe(`${BASE}${STT_PATH}`);
  });

  it("calls an injected fetch unbound", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    await stt(fetch).transcribe(audio(), "audio.webm");
    expect(only(calls)).toBeDefined();
    expect(calls[0]!.thisArg).toBeUndefined();
  });

  it("defaults to globalThis.fetch, called on globalThis", async () => {
    const { fetch, calls } = fakeFetch(() => json({ text: "hi" }));
    vi.stubGlobal("fetch", fetch);
    const client = new OpenAiTranscriber({ apiKey: KEY, baseUrl: BASE, model: "m" });
    expect(await client.transcribe(audio(), "audio.webm")).toBe("hi");
    expect(only(calls)).toBeDefined();
    expect(calls[0]!.thisArg).toBe(globalThis);
  });

  it("keeps the key out of serialized output", () => {
    const { fetch } = fakeFetch(() => json({ text: "hi" }));
    const client = stt(fetch);
    expect(JSON.stringify(client)).not.toContain(KEY);
    expect(Object.values(client)).not.toContain(KEY);
    expect(client.model).toBe("gpt-4o-mini-transcribe");
  });
});

describe("languageCode", () => {
  it("handles auto and blank", () => {
    expect(languageCode(undefined)).toBeUndefined();
    expect(languageCode("auto")).toBeUndefined();
    expect(languageCode("AUTO")).toBeUndefined();
    expect(languageCode(" ")).toBeUndefined();
    expect(languageCode(" de ")).toBe("de");
  });
});

// ---------------------------------------------------------------------------
// Anthropic cleanup

const MESSAGES_PATH = "/v1/messages";

function anthropicOk(content: unknown): Response {
  return json({
    id: "msg_1",
    type: "message",
    role: "assistant",
    model: "claude-haiku-5-5",
    content,
    stop_reason: "end_turn",
    stop_sequence: null,
    usage: { input_tokens: 10, output_tokens: 5 },
  });
}

function anthropic(
  fetch: typeof globalThis.fetch,
  overrides: { apiKey?: string; anthropicVersion?: string; timeoutMs?: number } = {},
) {
  return new AnthropicCleaner({
    apiKey: overrides.apiKey ?? KEY,
    baseUrl: BASE,
    fetch,
    model: "claude-haiku-5-5",
    ...(overrides.anthropicVersion !== undefined && { anthropicVersion: overrides.anthropicVersion }),
    ...(overrides.timeoutMs !== undefined && { timeoutMs: overrides.timeoutMs }),
  });
}

describe("AnthropicCleaner", () => {
  it("sends headers and body and concatenates text blocks", async () => {
    const { fetch, calls } = fakeFetch(() =>
      anthropicOk([
        { type: "text", text: "So I think " },
        { type: "thinking", thinking: "ignored" },
        { type: "text", text: "we should go." },
      ]),
    );
    const input = "um so i think we should go";
    expect(await anthropic(fetch).clean(input, { vocabulary: [] })).toBe(
      "So I think we should go.",
    );

    const req = only(calls);
    expect(req.method).toBe("POST");
    expect(req.url).toBe(`${BASE}${MESSAGES_PATH}`);
    expect(req.headers.get("x-api-key")).toBe(KEY);
    expect(req.headers.get("anthropic-version")).toBe("2026-10-21");
    expect(req.headers.get("anthropic-version")).toBe(DEFAULT_ANTHROPIC_VERSION);
    expect(req.headers.get("content-type")).toBe("application/json");
    expect(req.headers.has("authorization")).toBe(false);

    const body = await req.json();
    expect(body).toEqual({
      model: "claude-haiku-5-5",
      max_tokens: maxTokens(input),
      system: CLEANUP_PROMPT,
      messages: [{ role: "user", content: `<transcript>${input}</transcript>` }],
    });
    expect(body.messages[0].content).not.toContain("<vocabulary>");
  });

  it("includes the vocabulary only when non-empty", async () => {
    const first = fakeFetch(() => anthropicOk([{ type: "text", text: "Hello OpenWispr." }]));
    await anthropic(first.fetch).clean("hello open whisper", {
      vocabulary: ["OpenWispr", " ", "Tauri"],
    });
    expect((await only(first.calls).json()).messages[0].content).toBe(
      "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>hello open whisper</transcript>",
    );

    // Whitespace-only terms count as empty.
    const second = fakeFetch(() => anthropicOk([{ type: "text", text: "Hi." }]));
    await anthropic(second.fetch).clean("hi", { vocabulary: ["  "] });
    expect((await only(second.calls).json()).messages[0].content).toBe(
      "<transcript>hi</transcript>",
    );
  });

  it("sends the anthropic-version override", async () => {
    const { fetch, calls } = fakeFetch(() => anthropicOk([{ type: "text", text: "Hi." }]));
    const cleaner = anthropic(fetch, { anthropicVersion: "2027-03-01" });
    expect(cleaner.apiVersion).toBe("2027-03-01");
    await cleaner.clean("hi", { vocabulary: [] });
    expect(only(calls).headers.get("anthropic-version")).toBe("2027-03-01");
  });

  it("caps max_tokens at 4096 for long input", async () => {
    const { fetch, calls } = fakeFetch(() => anthropicOk([{ type: "text", text: "Hi." }]));
    await anthropic(fetch).clean("word ".repeat(5_000), { vocabulary: [] });
    expect((await only(calls).json()).max_tokens).toBe(4096);
  });

  it("treats stop_reason max_tokens as truncated", async () => {
    const { fetch } = fakeFetch(() =>
      json({
        type: "message",
        role: "assistant",
        content: [{ type: "text", text: "So I think we" }],
        stop_reason: "max_tokens",
      }),
    );
    const err = await expectProviderError(
      anthropic(fetch).clean("so i think we should go", { vocabulary: [] }),
      "truncated",
    );
    expect(err.service).toBe("cleanup");
  });

  it.each([
    [{ content: [], stop_reason: "end_turn" }, "empty_response"],
    [{ content: [{ type: "text", text: "  \n" }], stop_reason: "end_turn" }, "empty_response"],
    [{ stop_reason: "end_turn" }, "empty_response"],
    [{ content: [], stop_reason: "refusal" }, "rejected"],
    [{ content: "Hi.", stop_reason: "end_turn" }, "invalid_response"],
    [{ content: [{ text: "Hi." }], stop_reason: "end_turn" }, "invalid_response"],
    [{ content: [{ type: "text", text: "Hi." }], stop_reason: 7 }, "invalid_response"],
  ] as const)("maps %j to %s", async (body, kind) => {
    const { fetch } = fakeFetch(() => json(body));
    await expectProviderError(anthropic(fetch).clean("hi", { vocabulary: [] }), kind);
  });

  it("treats a non-JSON body as invalid_response", async () => {
    const { fetch } = fakeFetch(() => new Response("<html>", { status: 200 }));
    await expectProviderError(anthropic(fetch).clean("hi", { vocabulary: [] }), "invalid_response");
  });

  it.each([
    [401, "unauthorized"],
    [403, "unauthorized"],
    [429, "rate_limited"],
    [529, "http"],
    [500, "http"],
  ] as const)("maps HTTP %i to %s", async (status, kind) => {
    const { fetch } = fakeFetch(() =>
      json({ type: "error", error: { type: "x", message: "upstream-detail" } }, status),
    );
    await expectProviderError(anthropic(fetch).clean("hi", { vocabulary: [] }), kind, status);
  });

  it("sends nothing without a key", async () => {
    const { fetch, calls } = fakeFetch(() => anthropicOk([{ type: "text", text: "Hi." }]));
    await expectProviderError(
      anthropic(fetch, { apiKey: "  " }).clean("hi", { vocabulary: [] }),
      "missing_api_key",
    );
    expect(calls).toHaveLength(0);
  });

  it("maps a network failure to network", async () => {
    const { fetch } = fakeFetch(() => {
      throw new TypeError("fetch failed");
    });
    await expectProviderError(anthropic(fetch).clean("hi", { vocabulary: [] }), "network");
  });

  it("times out after timeoutMs, defaulting to 4000 ms", async () => {
    const timeout = vi.spyOn(AbortSignal, "timeout");
    const ok = fakeFetch(() => anthropicOk([{ type: "text", text: "Hi." }]));
    await anthropic(ok.fetch).clean("hi", { vocabulary: [] });
    expect(timeout).toHaveBeenLastCalledWith(DEFAULT_CLEANUP_TIMEOUT_MS);
    expect(DEFAULT_CLEANUP_TIMEOUT_MS).toBe(4_000);

    const slow = fakeFetch(hang);
    const err = await expectProviderError(
      anthropic(slow.fetch, { timeoutMs: 20 }).clean("hi", { vocabulary: [] }),
      "timeout",
    );
    expect(timeout).toHaveBeenLastCalledWith(20);
    expect(err.message).toContain("rules-based text");
  });

  it("keeps the key out of serialized output", () => {
    const { fetch } = fakeFetch(() => json({}));
    const cleaner = anthropic(fetch);
    expect(JSON.stringify(cleaner)).not.toContain(KEY);
    expect(Object.values(cleaner)).not.toContain(KEY);
  });
});

// ---------------------------------------------------------------------------
// OpenAI cleanup

const CHAT_PATH = "/v1/chat/completions";

function chatResponse(content: unknown, finishReason: unknown): Response {
  return json({
    id: "chatcmpl-1",
    object: "chat.completion",
    choices: [
      {
        index: 0,
        message: { role: "assistant", content },
        finish_reason: finishReason,
      },
    ],
  });
}

function openai(fetch: typeof globalThis.fetch, apiKey = KEY) {
  return new OpenAiCleaner({ apiKey, baseUrl: BASE, fetch, model: "gpt-6-luna" });
}

describe("OpenAiCleaner", () => {
  it("sends system and user messages", async () => {
    const { fetch, calls } = fakeFetch(() => chatResponse("Hello, OpenWispr.", "stop"));
    expect(await openai(fetch).clean("hello open whisper", { vocabulary: ["OpenWispr"] })).toBe(
      "Hello, OpenWispr.",
    );

    const req = only(calls);
    expect(req.method).toBe("POST");
    expect(req.url).toBe(`${BASE}${CHAT_PATH}`);
    expect(req.headers.get("authorization")).toBe(`Bearer ${KEY}`);
    expect(req.headers.get("content-type")).toMatch(/^application\/json/);
    expect(await req.json()).toEqual({
      model: "gpt-6-luna",
      messages: [
        { role: "system", content: CLEANUP_PROMPT },
        {
          role: "user",
          content: "<vocabulary>OpenWispr</vocabulary>\n<transcript>hello open whisper</transcript>",
        },
      ],
    });
  });

  it("omits an empty vocabulary", async () => {
    const { fetch, calls } = fakeFetch(() => chatResponse("Hi.", "stop"));
    await openai(fetch).clean("hi", { vocabulary: [] });
    expect((await only(calls).json()).messages[1].content).toBe("<transcript>hi</transcript>");
  });

  it("trims the output", async () => {
    const { fetch } = fakeFetch(() => chatResponse("  Hi.\n", "stop"));
    expect(await openai(fetch).clean("hi", { vocabulary: [] })).toBe("Hi.");
  });

  it.each([
    ["Hello, wor", "length", "truncated"],
    ["x", "content_filter", "rejected"],
    ["x", "tool_calls", "invalid_response"],
    ["x", null, "invalid_response"],
    [null, "stop", "empty_response"],
    [" ", "stop", "empty_response"],
    [42, "stop", "invalid_response"],
  ] as const)("rejects content %j with finish_reason %j as %s", async (content, finish, kind) => {
    const { fetch } = fakeFetch(() => chatResponse(content, finish));
    await expectProviderError(openai(fetch).clean("hello world", { vocabulary: [] }), kind);
  });

  it.each([{ choices: [] }, {}, { choices: "nope" }, { choices: [null] }])(
    "treats %j as invalid_response",
    async (body) => {
      const { fetch } = fakeFetch(() => json(body));
      await expectProviderError(openai(fetch).clean("hi", { vocabulary: [] }), "invalid_response");
    },
  );

  it.each([
    [401, "unauthorized"],
    [429, "rate_limited"],
    [502, "http"],
  ] as const)("maps HTTP %i to %s", async (status, kind) => {
    const { fetch } = fakeFetch(() => json({ error: { message: "upstream-detail" } }, status));
    await expectProviderError(openai(fetch).clean("hi", { vocabulary: [] }), kind, status);
  });

  it("sends nothing without a key", async () => {
    const { fetch, calls } = fakeFetch(() => chatResponse("Hi.", "stop"));
    await expectProviderError(openai(fetch, "").clean("hi", { vocabulary: [] }), "missing_api_key");
    expect(calls).toHaveLength(0);
  });

  it("times out with AbortSignal.timeout", async () => {
    const { fetch } = fakeFetch(hang);
    const cleaner = new OpenAiCleaner({ apiKey: KEY, baseUrl: BASE, fetch, model: "m", timeoutMs: 20 });
    await expectProviderError(cleaner.clean("hi", { vocabulary: [] }), "timeout");
  });

  it("keeps the key out of serialized output", () => {
    const { fetch } = fakeFetch(() => json({}));
    expect(JSON.stringify(openai(fetch))).not.toContain(KEY);
  });
});
