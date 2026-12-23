import { describe, expect, it } from "vitest";
import type { Context } from "hono";
import { createApp } from "./app";
import type { ServerConfig } from "./config";
import { MULTIPART_OVERHEAD_BYTES } from "./routes/transcribe";

const TOKEN = "test-access-token";
const OPENAI = "sk-test-openai";
const ORIGIN = "http://localhost:5173";
const UPSTREAM_SECRET = "upstream-secret-detail";

interface Call {
  url: string;
  init: RequestInit;
}

function baseConfig(overrides: Partial<ServerConfig> = {}): ServerConfig {
  return {
    port: 8787,
    accessToken: TOKEN,
    openaiApiKey: OPENAI,
    sttModel: "gpt-4o-mini-transcribe",
    cleanup: null,
    maxAudioBytes: 1024,
    rateLimitPerMin: 30,
    allowedOrigins: [ORIGIN],
    trustProxy: false,
    ...overrides,
  };
}

function setup(
  options: { config?: Partial<ServerConfig>; upstream?: () => Response } = {},
) {
  const calls: Call[] = [];
  const clock = { now: 1_000_000 };
  const upstream = options.upstream ?? (() => Response.json({ text: "hello world" }));
  const fetch: typeof globalThis.fetch = async (input, init) => {
    calls.push({ url: String(input), init: init ?? {} });
    return upstream();
  };
  const app = createApp({
    config: baseConfig(options.config),
    fetch,
    now: () => clock.now,
    // `app.request()` has no socket: key by a test header instead.
    clientKey: (c: Context) => c.req.header("x-test-client") ?? "client-a",
  });
  return { app, calls, clock };
}

function audioForm(
  options: { type?: string; name?: string; bytes?: number; fields?: Record<string, string> } = {},
): FormData {
  const form = new FormData();
  const blob = new Blob([new Uint8Array(options.bytes ?? 16).fill(7)], {
    type: options.type ?? "audio/webm",
  });
  form.append("file", blob, options.name ?? "audio.webm");
  for (const [k, v] of Object.entries(options.fields ?? {})) form.append(k, v);
  return form;
}

function post(
  app: ReturnType<typeof setup>["app"],
  body: BodyInit,
  headers: Record<string, string> = {},
) {
  return app.request("/api/transcribe", {
    method: "POST",
    body,
    headers: { authorization: `Bearer ${TOKEN}`, ...headers },
  });
}

describe("auth", () => {
  it("401 without a token, without calling upstream", async () => {
    const { app, calls } = setup();
    const res = await app.request("/api/transcribe", { method: "POST", body: audioForm() });
    expect(res.status).toBe(401);
    expect(await res.json()).toEqual({ error: "Unauthorized" });
    expect(calls).toHaveLength(0);
  });

  it.each([
    ["a wrong token", "Bearer nope"],
    ["a token with a suffix", `Bearer ${TOKEN}x`],
    ["a prefix of the token", `Bearer ${TOKEN.slice(0, -1)}`],
    ["another scheme", `Basic ${TOKEN}`],
    ["no token after the scheme", "Bearer "],
  ])("401 for %s, with the same generic body", async (_name, authorization) => {
    const { app } = setup();
    const res = await post(app, audioForm(), { authorization });
    expect(res.status).toBe(401);
    expect(await res.json()).toEqual({ error: "Unauthorized" });
  });

  it("accepts a lower-case scheme", async () => {
    const { app } = setup();
    const res = await post(app, audioForm(), { authorization: `bearer ${TOKEN}` });
    expect(res.status).toBe(200);
  });

  it("leaves health public", async () => {
    const { app } = setup();
    const res = await app.request("/api/health");
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ ok: true, cleanup: false });
  });

  it("protects unknown /api routes too", async () => {
    const { app } = setup();
    expect((await app.request("/api/nope")).status).toBe(401);
  });
});

describe("POST /api/transcribe", () => {
  it("200 forwards multipart with the original filename", async () => {
    const { app, calls } = setup();
    const res = await post(
      app,
      audioForm({
        name: "dictation.webm",
        type: "audio/webm",
        bytes: 32,
        fields: { language: "en", prompt: "OpenWispr, Hono" },
      }),
    );
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ text: "hello world" });

    expect(calls).toHaveLength(1);
    const call = calls[0]!;
    expect(call.url).toBe("https://api.openai.com/v1/audio/transcriptions");
    expect(call.init.method).toBe("POST");
    expect(new Headers(call.init.headers).get("authorization")).toBe(`Bearer ${OPENAI}`);
    const sent = call.init.body as FormData;
    expect(sent).toBeInstanceOf(FormData);
    const file = sent.get("file") as File;
    expect(file).toBeInstanceOf(File);
    expect(file.name).toBe("dictation.webm");
    expect(file.type).toBe("audio/webm");
    expect(file.size).toBe(32);
    expect(sent.get("model")).toBe("gpt-4o-mini-transcribe");
    expect(sent.get("language")).toBe("en");
    expect(sent.get("prompt")).toBe("OpenWispr, Hono");
  });

  it("omits language for auto and an empty prompt", async () => {
    const { app, calls } = setup();
    const res = await post(app, audioForm({ fields: { language: "auto", prompt: "  " } }));
    expect(res.status).toBe(200);
    const sent = calls[0]!.init.body as FormData;
    expect(sent.has("language")).toBe(false);
    expect(sent.has("prompt")).toBe(false);
  });

  it("accepts audio/webm;codecs=opus and forwards the bare type", async () => {
    const { app, calls } = setup();
    const res = await post(app, audioForm({ type: "audio/webm;codecs=opus", name: "audio.webm" }));
    expect(res.status).toBe(200);
    const file = (calls[0]!.init.body as FormData).get("file") as File;
    expect(file.name).toBe("audio.webm");
    expect(file.type).toBe("audio/webm");
  });

  it.each([
    ["audio/wav", "a.wav"],
    ["audio/mp4", "a.mp4"],
    ["audio/x-m4a", "a.m4a"],
    ["audio/ogg; codecs=opus", "a.ogg"],
    ["audio/mpeg", "a.mp3"],
    ["AUDIO/WEBM", "a.webm"],
  ])("accepts %s", async (type, name) => {
    const { app } = setup();
    expect((await post(app, audioForm({ type, name }))).status).toBe(200);
  });

  it("accepts by extension when the MIME type is generic", async () => {
    const { app, calls } = setup();
    const res = await post(app, audioForm({ type: "application/octet-stream", name: "clip.M4A" }));
    expect(res.status).toBe(200);
    const file = (calls[0]!.init.body as FormData).get("file") as File;
    expect(file.name).toBe("clip.M4A");
    expect(file.type).toBe("audio/mp4");
  });

  it("names the upload from the MIME type when the filename has no usable extension", async () => {
    const { app, calls } = setup();
    const res = await post(app, audioForm({ type: "audio/ogg;codecs=opus", name: "blob" }));
    expect(res.status).toBe(200);
    const file = (calls[0]!.init.body as FormData).get("file") as File;
    expect(file.name).toBe("audio.ogg");
    expect(file.type).toBe("audio/ogg");
  });

  it.each([
    ["text/plain", "notes.txt"],
    ["image/png", "audio"],
    ["", "audio.flac"],
  ])("415 for %s / %s", async (type, name) => {
    const { app, calls } = setup();
    const res = await post(app, audioForm({ type, name }));
    expect(res.status).toBe(415);
    expect(calls).toHaveLength(0);
  });

  it("413 when the file is over MAX_AUDIO_BYTES", async () => {
    const { app, calls } = setup({ config: { maxAudioBytes: 1024 } });
    const res = await post(app, audioForm({ bytes: 1025 }));
    expect(res.status).toBe(413);
    expect(await res.json()).toEqual({ error: "The audio file is too large." });
    expect(calls).toHaveLength(0);
  });

  it("413 from bodyLimit when the request body is oversize (streamed)", async () => {
    const { app, calls } = setup({ config: { maxAudioBytes: 1024 } });
    const res = await post(app, audioForm({ bytes: 1024 + MULTIPART_OVERHEAD_BYTES + 1 }));
    expect(res.status).toBe(413);
    expect(calls).toHaveLength(0);
  });

  it("413 from bodyLimit on an oversize Content-Length", async () => {
    const { app, calls } = setup({ config: { maxAudioBytes: 1024 } });
    const size = 1024 + MULTIPART_OVERHEAD_BYTES + 1;
    const res = await post(app, new Uint8Array(size), {
      "content-type": "multipart/form-data; boundary=x",
      "content-length": String(size),
    });
    expect(res.status).toBe(413);
    expect(calls).toHaveLength(0);
  });

  it("400 for a missing file, an empty file or a non-multipart body", async () => {
    const { app, calls } = setup();
    const noFile = new FormData();
    noFile.append("language", "en");
    expect((await post(app, noFile)).status).toBe(400);
    expect((await post(app, audioForm({ bytes: 0 }))).status).toBe(400);
    expect(
      (await post(app, JSON.stringify({ file: "x" }), { "content-type": "application/json" }))
        .status,
    ).toBe(400);
    expect(calls).toHaveLength(0);
  });

  it("502 on upstream 500, without leaking the upstream body or the key", async () => {
    const { app, calls } = setup({
      upstream: () =>
        new Response(JSON.stringify({ error: { message: UPSTREAM_SECRET } }), {
          status: 500,
          statusText: UPSTREAM_SECRET,
          headers: { "content-type": "application/json", "x-upstream": UPSTREAM_SECRET },
        }),
    });
    const res = await post(app, audioForm());
    expect(res.status).toBe(502);
    expect(calls).toHaveLength(1);
    const text = await res.text();
    expect(JSON.parse(text)).toEqual({ error: "The transcription service failed. Try again later." });
    expect(text).not.toContain(UPSTREAM_SECRET);
    expect(text).not.toContain(OPENAI);
    expect(text).not.toContain("500");
    expect(res.headers.get("x-upstream")).toBeNull();
  });

  it.each([
    ["401", () => new Response(UPSTREAM_SECRET, { status: 401 })],
    ["429", () => new Response(UPSTREAM_SECRET, { status: 429 })],
    ["a malformed body", () => new Response(UPSTREAM_SECRET, { status: 200 })],
    ["a missing text field", () => Response.json({ detail: UPSTREAM_SECRET })],
  ])("502 on upstream %s", async (_name, upstream) => {
    const { app } = setup({ upstream });
    const res = await post(app, audioForm());
    expect(res.status).toBe(502);
    expect(await res.text()).not.toContain(UPSTREAM_SECRET);
  });

  it("502 when the upstream fetch rejects", async () => {
    const { app } = setup({
      upstream: () => {
        throw new TypeError(`fetch failed: ${UPSTREAM_SECRET}`);
      },
    });
    const res = await post(app, audioForm());
    expect(res.status).toBe(502);
    expect(await res.text()).not.toContain(UPSTREAM_SECRET);
  });
});

describe("rate limit", () => {
  it("429 with Retry-After after the limit, then resets with the window", async () => {
    const { app, calls, clock } = setup({ config: { rateLimitPerMin: 2 } });
    expect((await post(app, audioForm())).status).toBe(200);
    clock.now += 20_000;
    expect((await post(app, audioForm())).status).toBe(200);

    const limited = await post(app, audioForm());
    expect(limited.status).toBe(429);
    expect(limited.headers.get("retry-after")).toBe("40");
    expect(calls).toHaveLength(2);

    clock.now += 39_999;
    expect((await post(app, audioForm())).status).toBe(429);
    clock.now += 1;
    expect((await post(app, audioForm())).status).toBe(200);
  });

  it("counts unauthenticated requests, so token guessing is throttled", async () => {
    const { app } = setup({ config: { rateLimitPerMin: 1 } });
    const guess = await post(app, audioForm(), { authorization: "Bearer guess" });
    expect(guess.status).toBe(401);
    expect((await post(app, audioForm())).status).toBe(429);
  });

  it("keys by clientKey, so clients don't share a budget", async () => {
    const { app } = setup({ config: { rateLimitPerMin: 1 } });
    expect((await post(app, audioForm(), { "x-test-client": "a" })).status).toBe(200);
    expect((await post(app, audioForm(), { "x-test-client": "a" })).status).toBe(429);
    expect((await post(app, audioForm(), { "x-test-client": "b" })).status).toBe(200);
  });

  it("ignores X-Forwarded-For unless TRUST_PROXY", async () => {
    const { app } = setup({ config: { rateLimitPerMin: 1 } });
    expect((await post(app, audioForm(), { "x-forwarded-for": "10.0.0.1" })).status).toBe(200);
    expect((await post(app, audioForm(), { "x-forwarded-for": "10.0.0.2" })).status).toBe(429);
  });

  it("keys by the last X-Forwarded-For hop with TRUST_PROXY", async () => {
    const { app } = setup({ config: { rateLimitPerMin: 1, trustProxy: true } });
    const xff = (value: string) => ({ "x-forwarded-for": value });
    expect((await post(app, audioForm(), xff("1.1.1.1, 10.0.0.1"))).status).toBe(200);
    // A spoofed first hop doesn't buy a fresh budget.
    expect((await post(app, audioForm(), xff("2.2.2.2, 10.0.0.1"))).status).toBe(429);
    expect((await post(app, audioForm(), xff("10.0.0.2"))).status).toBe(200);
  });

  it("doesn't limit health", async () => {
    const { app } = setup({ config: { rateLimitPerMin: 1 } });
    for (let i = 0; i < 3; i++) expect((await app.request("/api/health")).status).toBe(200);
  });
});

describe("CORS", () => {
  const preflight = (origin: string) => ({
    method: "OPTIONS",
    headers: {
      origin,
      "access-control-request-method": "POST",
      "access-control-request-headers": "authorization",
    },
  });

  it("answers the preflight for an allowed origin without a token", async () => {
    const { app } = setup();
    const res = await app.request("/api/transcribe", preflight(ORIGIN));
    expect(res.status).toBe(204);
    expect(res.headers.get("access-control-allow-origin")).toBe(ORIGIN);
    expect(res.headers.get("access-control-allow-methods")).toContain("POST");
    expect(res.headers.get("access-control-allow-headers")?.toLowerCase()).toContain(
      "authorization",
    );
  });

  it("doesn't allow other origins", async () => {
    const { app } = setup();
    const res = await app.request("/api/transcribe", preflight("https://evil.example"));
    expect(res.headers.get("access-control-allow-origin")).toBeNull();
  });

  it("adds the CORS header to errors, so the browser can read them", async () => {
    const { app } = setup();
    const res = await app.request("/api/transcribe", {
      method: "POST",
      body: audioForm(),
      headers: { origin: ORIGIN },
    });
    expect(res.status).toBe(401);
    expect(res.headers.get("access-control-allow-origin")).toBe(ORIGIN);
  });
});
