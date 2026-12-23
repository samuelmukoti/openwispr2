import { describe, expect, it } from "vitest";
import type { Context } from "hono";
import { CLEANUP_PROMPT, DEFAULT_ANTHROPIC_VERSION } from "@openwispr/core-ts";
import { createApp } from "./app";
import type { CleanupConfig, ServerConfig } from "./config";
import { MAX_CLEANUP_BODY_BYTES, MAX_CLEANUP_CHARS } from "./routes/cleanup";

const TOKEN = "test-access-token";
const OPENAI = "sk-test-openai";
const ANTHROPIC = "sk-ant-test";
const UPSTREAM_SECRET = "upstream-secret-detail";

const ANTHROPIC_CLEANUP: CleanupConfig = {
  provider: "anthropic",
  apiKey: ANTHROPIC,
  model: "claude-haiku-5-5",
  timeoutMs: 4000,
};
const OPENAI_CLEANUP: CleanupConfig = {
  provider: "openai",
  apiKey: OPENAI,
  model: "gpt-6-luna",
  timeoutMs: 4000,
};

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
    cleanup: ANTHROPIC_CLEANUP,
    maxAudioBytes: 1024,
    rateLimitPerMin: 30,
    allowedOrigins: ["http://localhost:5173"],
    trustProxy: false,
    ...overrides,
  };
}

const anthropicReply = (text: string) =>
  Response.json({ content: [{ type: "text", text }], stop_reason: "end_turn" });

function setup(options: { config?: Partial<ServerConfig>; upstream?: () => Response } = {}) {
  const calls: Call[] = [];
  const upstream = options.upstream ?? (() => anthropicReply("Hello, world."));
  const fetch: typeof globalThis.fetch = async (input, init) => {
    calls.push({ url: String(input), init: init ?? {} });
    return upstream();
  };
  const app = createApp({
    config: baseConfig(options.config),
    fetch,
    now: () => 1_000_000,
    clientKey: (c: Context) => c.req.header("x-test-client") ?? "client-a",
  });
  return { app, calls };
}

function post(app: ReturnType<typeof setup>["app"], body: unknown, raw = false) {
  return app.request("/api/cleanup", {
    method: "POST",
    body: raw ? (body as BodyInit) : JSON.stringify(body),
    headers: { authorization: `Bearer ${TOKEN}`, "content-type": "application/json" },
  });
}

function sentJson(call: Call): Record<string, unknown> {
  return JSON.parse(call.init.body as string) as Record<string, unknown>;
}

describe("POST /api/cleanup", () => {
  it("200 runs Anthropic with the shared prompt and returns { text }", async () => {
    const { app, calls } = setup();
    const res = await post(app, { text: "um hello world", vocabulary: ["OpenWispr", "Hono"] });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ text: "Hello, world." });

    expect(calls).toHaveLength(1);
    const call = calls[0]!;
    expect(call.url).toBe("https://api.anthropic.com/v1/messages");
    expect(call.init.method).toBe("POST");
    const headers = new Headers(call.init.headers);
    expect(headers.get("x-api-key")).toBe(ANTHROPIC);
    expect(headers.get("anthropic-version")).toBe(DEFAULT_ANTHROPIC_VERSION);
    expect(headers.get("content-type")).toBe("application/json");
    expect(call.init.signal).toBeInstanceOf(AbortSignal);
    const sent = sentJson(call);
    expect(sent.model).toBe("claude-haiku-5-5");
    expect(sent.system).toBe(CLEANUP_PROMPT);
    expect(sent.max_tokens).toEqual(expect.any(Number));
    expect(sent.messages).toEqual([
      {
        role: "user",
        content: "<vocabulary>OpenWispr, Hono</vocabulary>\n<transcript>um hello world</transcript>",
      },
    ]);
  });

  it("200 runs OpenAI when that's the configured provider", async () => {
    const { app, calls } = setup({
      config: { cleanup: OPENAI_CLEANUP },
      upstream: () =>
        Response.json({
          choices: [{ finish_reason: "stop", message: { content: "Hello there." } }],
        }),
    });
    const res = await post(app, { text: "uh hello there", vocabulary: [] });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ text: "Hello there." });

    const call = calls[0]!;
    expect(call.url).toBe("https://api.openai.com/v1/chat/completions");
    expect(new Headers(call.init.headers).get("authorization")).toBe(`Bearer ${OPENAI}`);
    const sent = sentJson(call);
    expect(sent.model).toBe("gpt-6-luna");
    expect(sent.messages).toEqual([
      { role: "system", content: CLEANUP_PROMPT },
      { role: "user", content: "<transcript>uh hello there</transcript>" },
    ]);
  });

  it("treats a missing vocabulary as empty", async () => {
    const { app, calls } = setup();
    expect((await post(app, { text: "hello" })).status).toBe(200);
    const messages = sentJson(calls[0]!).messages as { content: string }[];
    expect(messages[0]!.content).toBe("<transcript>hello</transcript>");
  });

  it("doesn't apply the guard: the provider's output is returned as is", async () => {
    const reply = "Sure! Here is a much longer answer than the transcript ever was.";
    const { app } = setup({ upstream: () => anthropicReply(reply) });
    const res = await post(app, { text: "hi", vocabulary: [] });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ text: reply });
  });

  it("503 when cleanup isn't configured, without calling upstream", async () => {
    const { app, calls } = setup({ config: { cleanup: null } });
    const res = await post(app, { text: "hello", vocabulary: [] });
    expect(res.status).toBe(503);
    expect(await res.json()).toEqual({ error: "Cleanup is not configured on this server." });
    expect(calls).toHaveLength(0);
  });

  it("401 without a token", async () => {
    const { app, calls } = setup();
    const res = await app.request("/api/cleanup", {
      method: "POST",
      body: JSON.stringify({ text: "hello", vocabulary: [] }),
      headers: { "content-type": "application/json" },
    });
    expect(res.status).toBe(401);
    expect(calls).toHaveLength(0);
  });

  it("accepts exactly MAX_CLEANUP_CHARS characters, counting code points", async () => {
    const { app, calls } = setup();
    // Each emoji is two UTF-16 units but one character.
    expect((await post(app, { text: "😀".repeat(MAX_CLEANUP_CHARS) })).status).toBe(200);
    expect((await post(app, { text: "a".repeat(MAX_CLEANUP_CHARS) })).status).toBe(200);
    expect(calls).toHaveLength(2);
  });

  it("400 on oversize text, without calling upstream", async () => {
    const { app, calls } = setup();
    const res = await post(app, { text: "a".repeat(MAX_CLEANUP_CHARS + 1), vocabulary: [] });
    expect(res.status).toBe(400);
    expect(await res.json()).toEqual({ error: "`text` is longer than 20000 characters." });
    expect((await post(app, { text: "😀".repeat(MAX_CLEANUP_CHARS + 1) })).status).toBe(400);
    expect(calls).toHaveLength(0);
  });

  it.each([
    ["a non-JSON body", "not json", true],
    ["a JSON array", ["hello"], false],
    ["null", null, false],
    ["a missing text", { vocabulary: [] }, false],
    ["a non-string text", { text: 42, vocabulary: [] }, false],
    ["a blank text", { text: "  \n ", vocabulary: [] }, false],
    ["a non-array vocabulary", { text: "hello", vocabulary: "Hono" }, false],
    ["a non-string vocabulary term", { text: "hello", vocabulary: ["Hono", 1] }, false],
  ])("400 for %s", async (_name, body, raw) => {
    const { app, calls } = setup();
    expect((await post(app, body, raw)).status).toBe(400);
    expect(calls).toHaveLength(0);
  });

  it("413 when the raw body is over the cap", async () => {
    const { app, calls } = setup();
    const res = await post(app, { text: "a", pad: "x".repeat(MAX_CLEANUP_BODY_BYTES) });
    expect(res.status).toBe(413);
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
    const res = await post(app, { text: "hello", vocabulary: [] });
    expect(res.status).toBe(502);
    expect(calls).toHaveLength(1);
    const text = await res.text();
    expect(JSON.parse(text)).toEqual({ error: "The cleanup service failed. Try again later." });
    expect(text).not.toContain(UPSTREAM_SECRET);
    expect(text).not.toContain(ANTHROPIC);
    expect(text).not.toContain("500");
    expect(res.headers.get("x-upstream")).toBeNull();
  });

  it.each([
    ["401", () => new Response(UPSTREAM_SECRET, { status: 401 })],
    ["429", () => new Response(UPSTREAM_SECRET, { status: 429 })],
    ["a malformed body", () => new Response(UPSTREAM_SECRET, { status: 200 })],
    ["a truncated reply", () => Response.json({ content: [], stop_reason: "max_tokens" })],
    ["an empty reply", () => anthropicReply("   ")],
  ])("502 on upstream %s", async (_name, upstream) => {
    const { app } = setup({ upstream });
    const res = await post(app, { text: "hello", vocabulary: [] });
    expect(res.status).toBe(502);
    expect(await res.text()).not.toContain(UPSTREAM_SECRET);
  });

  it("502 when the upstream fetch rejects", async () => {
    const { app } = setup({
      upstream: () => {
        throw new TypeError(`fetch failed: ${UPSTREAM_SECRET}`);
      },
    });
    const res = await post(app, { text: "hello", vocabulary: [] });
    expect(res.status).toBe(502);
    expect(await res.text()).not.toContain(UPSTREAM_SECRET);
  });
});
