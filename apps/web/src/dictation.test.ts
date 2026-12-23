import { describe, expect, it, vi } from "vitest";
import { ApiError } from "./api";
import { finishTranscript } from "./dictation";

const dictionary = { vocabulary: ["Hono"], replacements: [{ from: "hono js", to: "Hono.js" }] };
const RAW = "um so I like hono js [BLANK_AUDIO]";

describe("finishTranscript", () => {
  it("raw mode keeps fillers but applies artifacts and replacements", async () => {
    const cleanup = vi.fn();
    const out = await finishTranscript(RAW, { mode: "raw", dictionary, cleanup });
    expect(out).toEqual({ text: "um so I like Hono.js" });
    expect(cleanup).not.toHaveBeenCalled();
  });

  it("rules mode removes fillers and never calls cleanup", async () => {
    const cleanup = vi.fn();
    const out = await finishTranscript(RAW, { mode: "rules", dictionary, cleanup });
    expect(out.text).toBe("So I like Hono.js");
    expect(cleanup).not.toHaveBeenCalled();
  });

  it("llm mode sends the rules text with the vocabulary and uses accepted output", async () => {
    const cleanup = vi.fn(async () => "So I like hono js.");
    const out = await finishTranscript(RAW, { mode: "llm", dictionary, cleanup });
    expect(cleanup).toHaveBeenCalledWith("So I like Hono.js", ["Hono"]);
    expect(out).toEqual({ text: "So I like Hono.js." });
  });

  it("falls back to the rules text when the guard rejects the output", async () => {
    const cleanup = vi.fn(async () => "<transcript>So I like Hono.js</transcript>");
    const out = await finishTranscript(RAW, { mode: "llm", dictionary, cleanup });
    expect(out.text).toBe("So I like Hono.js");
    expect(out.notice).toMatch(/rejected/);
  });

  it("falls back to the rules text when cleanup fails", async () => {
    const cleanup = vi.fn(async () => {
      throw new ApiError(503, "Cleanup is not configured on this server.");
    });
    const out = await finishTranscript(RAW, { mode: "llm", dictionary, cleanup });
    expect(out.text).toBe("So I like Hono.js");
    expect(out.notice).toContain("Cleanup is not configured on this server");
  });

  it("skips cleanup when the rules text is empty", async () => {
    const cleanup = vi.fn();
    const out = await finishTranscript("[BLANK_AUDIO] um", { mode: "llm", dictionary, cleanup });
    expect(out.text).toBe("");
    expect(cleanup).not.toHaveBeenCalled();
  });
});
