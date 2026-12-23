import { describe, expect, it } from "vitest";
import { CLEANUP_PROMPT, FILLER_WORDS, MODELS, POSTPROCESS_VECTORS } from "./index";

// Staleness of generated/shared.ts is checked by `node scripts/sync-shared.mjs --check`.
describe("generated shared data", () => {
  it("exposes the trimmed cleanup prompt", () => {
    expect(CLEANUP_PROMPT.startsWith("You clean up dictated text.")).toBe(true);
    expect(CLEANUP_PROMPT).toBe(CLEANUP_PROMPT.trim());
  });

  it("exposes the filler words", () => {
    expect(FILLER_WORDS).toContain("um");
  });

  it("exposes both platform default models", () => {
    expect(MODELS.map((m) => m.id)).toEqual(expect.arrayContaining(["base.en", "base.en-q5_1"]));
  });

  it("exposes the post-processing vectors with control characters intact", () => {
    expect(POSTPROCESS_VECTORS.length).toBeGreaterThan(0);
    expect(POSTPROCESS_VECTORS.some((v) => v.input.includes("\u0000"))).toBe(true);
  });
});
