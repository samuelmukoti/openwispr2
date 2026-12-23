// App-level wiring: the public health check, CORS on every `/api/*` route
// and the bearer check in front of everything but health.

import { describe, expect, it } from "vitest";
import type { Context } from "hono";
import { createApp } from "./app";
import type { ServerConfig } from "./config";

const TOKEN = "test-access-token";
const ORIGIN = "http://localhost:5173";
const OTHER_ORIGIN = "https://app.example.com";

function setup(overrides: Partial<ServerConfig> = {}) {
  let upstreamCalls = 0;
  const config: ServerConfig = {
    port: 8787,
    accessToken: TOKEN,
    openaiApiKey: "sk-test-openai",
    sttModel: "gpt-4o-mini-transcribe",
    cleanup: { provider: "openai", apiKey: "sk-test-openai", model: "gpt-6-luna", timeoutMs: 4000 },
    maxAudioBytes: 1024,
    rateLimitPerMin: 30,
    allowedOrigins: [ORIGIN, OTHER_ORIGIN],
    trustProxy: false,
    ...overrides,
  };
  const app = createApp({
    config,
    fetch: async () => {
      upstreamCalls++;
      return new Response(null, { status: 500 });
    },
    now: () => 1_000_000,
    clientKey: (c: Context) => c.req.header("x-test-client") ?? "client-a",
  });
  return { app, upstreamCalls: () => upstreamCalls };
}

const preflight = (origin: string) => ({
  method: "OPTIONS",
  headers: {
    origin,
    "access-control-request-method": "POST",
    "access-control-request-headers": "authorization, content-type",
  },
});

describe("GET /api/health", () => {
  it("reports cleanup: true when a cleanup provider is configured", async () => {
    const { app } = setup();
    const res = await app.request("/api/health");
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ ok: true, cleanup: true });
  });

  it("reports cleanup: false when cleanup is disabled", async () => {
    const { app } = setup({ cleanup: null });
    expect(await (await app.request("/api/health")).json()).toEqual({ ok: true, cleanup: false });
  });

  it("ignores a wrong token rather than rejecting it", async () => {
    const { app } = setup();
    const res = await app.request("/api/health", { headers: { authorization: "Bearer nope" } });
    expect(res.status).toBe(200);
  });
});

describe("CORS", () => {
  it.each([
    ["/api/cleanup", ORIGIN],
    ["/api/transcribe", ORIGIN],
    ["/api/cleanup", OTHER_ORIGIN],
  ])("answers the preflight for %s from %s without a token", async (path, origin) => {
    const { app } = setup();
    const res = await app.request(path, preflight(origin));
    expect(res.status).toBe(204);
    expect(res.headers.get("access-control-allow-origin")).toBe(origin);
    expect(res.headers.get("access-control-allow-methods")).toContain("POST");
    const allowed = res.headers.get("access-control-allow-headers")?.toLowerCase() ?? "";
    expect(allowed).toContain("authorization");
    expect(allowed).toContain("content-type");
    expect(res.headers.get("access-control-max-age")).toBe("600");
  });

  it.each(["https://evil.example", "http://localhost:5174", `${ORIGIN}.evil.example`])(
    "sends no Access-Control-Allow-Origin to %s",
    async (origin) => {
      const { app } = setup();
      const pre = await app.request("/api/cleanup", preflight(origin));
      expect(pre.headers.get("access-control-allow-origin")).toBeNull();

      const res = await app.request("/api/health", { headers: { origin } });
      expect(res.status).toBe(200);
      expect(res.headers.get("access-control-allow-origin")).toBeNull();
    },
  );

  it("adds the header to an allowed origin's actual response", async () => {
    const { app } = setup();
    const res = await app.request("/api/health", { headers: { origin: ORIGIN } });
    expect(res.headers.get("access-control-allow-origin")).toBe(ORIGIN);
  });
});

describe("auth", () => {
  it.each([
    ["POST", "/api/cleanup"],
    ["POST", "/api/transcribe"],
    ["GET", "/api/cleanup"],
    ["GET", "/api/unknown"],
    ["POST", "/api/health-check"],
  ])("%s %s is 401 without a token", async (method, path) => {
    const { app, upstreamCalls } = setup();
    const res = await app.request(path, { method });
    expect(res.status).toBe(401);
    expect(await res.json()).toEqual({ error: "Unauthorized" });
    expect(res.headers.get("www-authenticate")).toContain("Bearer");
    expect(upstreamCalls()).toBe(0);
  });

  it("404 for an unknown /api route with a valid token", async () => {
    const { app } = setup();
    const res = await app.request("/api/unknown", {
      headers: { authorization: `Bearer ${TOKEN}` },
    });
    expect(res.status).toBe(404);
    expect(await res.json()).toEqual({ error: "Not found" });
  });
});
