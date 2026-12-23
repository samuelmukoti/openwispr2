import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError, NeedsToken, cleanup, transcribe } from "./api";
import { setAccessToken } from "./storage";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

function fakeFetch(response: Response | (() => Promise<Response>)) {
  return vi.fn<typeof globalThis.fetch>(async () =>
    typeof response === "function" ? response() : response,
  );
}

function requestOf(fetch: ReturnType<typeof fakeFetch>, call = 0): { url: string; init: RequestInit } {
  const [url, init] = fetch.mock.calls[call]!;
  return { url: String(url), init: init! };
}

function headersOf(init: RequestInit): Headers {
  return new Headers(init.headers);
}

beforeEach(() => {
  sessionStorage.clear();
});

describe("transcribe", () => {
  it("posts multipart file=audio.<ext>, language and prompt with the bearer token", async () => {
    setAccessToken("secret-token");
    const fetch = fakeFetch(jsonResponse({ text: "hello world" }));
    const blob = new Blob(["abc"], { type: "audio/webm;codecs=opus" });

    const text = await transcribe(blob, "webm", { language: "de", prompt: "Kubernetes, Hono" }, { fetch });

    expect(text).toBe("hello world");
    expect(fetch).toHaveBeenCalledTimes(1);
    const { url, init } = requestOf(fetch);
    expect(url).toBe("/api/transcribe");
    expect(init.method).toBe("POST");
    expect(headersOf(init).get("authorization")).toBe("Bearer secret-token");
    // The browser sets the multipart boundary itself.
    expect(headersOf(init).has("content-type")).toBe(false);

    const form = init.body as FormData;
    expect(form).toBeInstanceOf(FormData);
    const file = form.get("file") as File;
    expect(file.name).toBe("audio.webm");
    expect(file.type).toBe("audio/webm;codecs=opus");
    expect(file.size).toBe(3);
    expect(form.get("language")).toBe("de");
    expect(form.get("prompt")).toBe("Kubernetes, Hono");
  });

  it("omits language and prompt when they are not given", async () => {
    setAccessToken("t");
    const fetch = fakeFetch(jsonResponse({ text: "x" }));
    await transcribe(new Blob(["a"], { type: "audio/mp4" }), "mp4", {}, { fetch, baseUrl: "https://srv" });

    const { url, init } = requestOf(fetch);
    expect(url).toBe("https://srv/api/transcribe");
    const form = init.body as FormData;
    expect((form.get("file") as File).name).toBe("audio.mp4");
    expect(form.has("language")).toBe(false);
    expect(form.has("prompt")).toBe(false);
  });

  it("throws NeedsToken and sends nothing without a token", async () => {
    const fetch = fakeFetch(jsonResponse({ text: "x" }));
    await expect(transcribe(new Blob(["a"]), "webm", {}, { fetch })).rejects.toMatchObject({
      name: "NeedsToken",
      reason: "missing",
    });
    expect(fetch).not.toHaveBeenCalled();
  });

  it("throws NeedsToken(rejected) on 401", async () => {
    setAccessToken("wrong");
    const fetch = fakeFetch(jsonResponse({ error: "Unauthorized" }, 401));
    const err = await transcribe(new Blob(["a"]), "ogg", {}, { fetch }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(NeedsToken);
    expect((err as NeedsToken).reason).toBe("rejected");
  });

  it("surfaces the server's error message with the status", async () => {
    setAccessToken("t");
    const fetch = fakeFetch(jsonResponse({ error: "The audio file is too large." }, 413));
    const err = await transcribe(new Blob(["a"]), "webm", {}, { fetch }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(err).toMatchObject({ status: 413, message: "The audio file is too large." });
  });

  it("maps a network failure to ApiError with status 0", async () => {
    setAccessToken("t");
    const fetch = fakeFetch(() => Promise.reject(new TypeError("Failed to fetch")));
    const err = await transcribe(new Blob(["a"]), "webm", {}, { fetch }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect((err as ApiError).status).toBe(0);
  });

  it("rejects a 200 without a text field", async () => {
    setAccessToken("t");
    const fetch = fakeFetch(jsonResponse({ nope: 1 }));
    await expect(transcribe(new Blob(["a"]), "webm", {}, { fetch })).rejects.toBeInstanceOf(ApiError);
  });
});

describe("cleanup", () => {
  it("posts JSON { text, vocabulary } with the bearer token", async () => {
    setAccessToken("secret-token");
    const fetch = fakeFetch(jsonResponse({ text: "Cleaned." }));

    const text = await cleanup("cleaned", ["Hono", "Vite"], { fetch });

    expect(text).toBe("Cleaned.");
    const { url, init } = requestOf(fetch);
    expect(url).toBe("/api/cleanup");
    expect(init.method).toBe("POST");
    const headers = headersOf(init);
    expect(headers.get("authorization")).toBe("Bearer secret-token");
    expect(headers.get("content-type")).toBe("application/json");
    expect(JSON.parse(init.body as string)).toEqual({ text: "cleaned", vocabulary: ["Hono", "Vite"] });
  });

  it("throws NeedsToken and sends nothing without a token", async () => {
    const fetch = fakeFetch(jsonResponse({ text: "x" }));
    await expect(cleanup("text", [], { fetch })).rejects.toBeInstanceOf(NeedsToken);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("uses an injected token source", async () => {
    const fetch = fakeFetch(jsonResponse({ text: "x" }));
    await cleanup("text", [], { fetch, getToken: () => "injected" });
    expect(headersOf(requestOf(fetch).init).get("authorization")).toBe("Bearer injected");
  });

  it("surfaces 503 when cleanup is not configured", async () => {
    setAccessToken("t");
    const fetch = fakeFetch(jsonResponse({ error: "Cleanup is not configured on this server." }, 503));
    await expect(cleanup("text", [], { fetch })).rejects.toMatchObject({ status: 503 });
  });
});
