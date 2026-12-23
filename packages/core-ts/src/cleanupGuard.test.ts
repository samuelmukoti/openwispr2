import { describe, expect, it } from "vitest";
import { CLEANUP_PROMPT, accept, buildCleanupUserMessage, cleanupGuard, maxTokens } from "./index";

// Same cases as the unit tests in crates/openwispr-core/src/cleanup_guard.rs.

/** `n` distinct words. */
const words = (n: number) => Array.from({ length: n }, (_, i) => `w${i}`).join(" ");

describe("accept", () => {
  it("accepts a normal cleanup", () => {
    expect(
      accept("um so i think we should go to the store", "So I think we should go to the store."),
    ).toBe(true);
    expect(accept("hello world", "Hello, world.")).toBe(true);
    expect(accept(words(10), words(10))).toBe(true);
  });

  it("is also reachable as cleanupGuard.accept", () => {
    expect(cleanupGuard.accept).toBe(accept);
  });

  it("rejects empty output", () => {
    expect(accept("hello world", "")).toBe(false);
  });

  it("rejects whitespace-only output", () => {
    expect(accept("hello world", "  \n\t ")).toBe(false);
  });

  it("rejects echoed tags", () => {
    const input = "send the report today";
    expect(accept(input, "<transcript>Send the report today.</transcript>")).toBe(false);
    expect(accept(input, "Send the report today.</transcript>")).toBe(false);
    expect(accept(input, "<transcript Send the report today.")).toBe(false);
    expect(accept(input, "<vocabulary>x</vocabulary> Send the report today.")).toBe(false);
    expect(accept(input, "Send the report <today>.")).toBe(true);
  });

  it("uses +4 as the upper bound for short inputs", () => {
    // in = 2: max(6, 3) = 6.
    expect(accept(words(2), words(6))).toBe(true);
    expect(accept(words(2), words(7))).toBe(false);
    // in = 0: max(4, 0) = 4.
    expect(accept("", words(4))).toBe(true);
    expect(accept("   ", words(5))).toBe(false);
  });

  it("uses 1.5x as the upper bound for long inputs", () => {
    // in = 9: max(13, ceil(13.5) = 14) = 14.
    expect(accept(words(9), words(14))).toBe(true);
    expect(accept(words(9), words(15))).toBe(false);
    // in = 20: max(24, 30) = 30.
    expect(accept(words(20), words(30))).toBe(true);
    expect(accept(words(20), words(31))).toBe(false);
  });

  it("rejects a short question answered at length", () => {
    const answer = "Paris is the capital of France and has been for many centuries now.";
    expect(accept("what is the capital of france", answer)).toBe(false);
  });

  it("applies the lower bound from eight words", () => {
    // in = 8: out must be >= 4.
    expect(accept(words(8), words(4))).toBe(true);
    expect(accept(words(8), words(3))).toBe(false);
    // in = 9: out must be >= 4.5, i.e. 5.
    expect(accept(words(9), words(5))).toBe(true);
    expect(accept(words(9), words(4))).toBe(false);
  });

  it("skips the lower bound below eight words", () => {
    expect(accept(words(7), words(1))).toBe(true);
  });

  it("counts whitespace-separated tokens as words", () => {
    // Tabs, newlines and runs of spaces all separate words; punctuation
    // attached to a word does not add one.
    expect(accept("a b", "one,\ttwo\n\nthree   four. five! six?")).toBe(true);
    expect(accept("a b", "one two three four five six seven")).toBe(false);
  });
});

describe("cleanup request pieces", () => {
  it("exposes the trimmed system prompt", () => {
    expect(CLEANUP_PROMPT.startsWith("You clean up dictated text.")).toBe(true);
    expect(CLEANUP_PROMPT.endsWith("commentary.")).toBe(true);
  });

  it("builds the user message with vocabulary", () => {
    expect(buildCleanupUserMessage("hello open whisper", ["OpenWispr", "Tauri"])).toBe(
      "<vocabulary>OpenWispr, Tauri</vocabulary>\n<transcript>hello open whisper</transcript>",
    );
  });

  it("omits an empty vocabulary", () => {
    expect(buildCleanupUserMessage("hi", [])).toBe("<transcript>hi</transcript>");
    expect(buildCleanupUserMessage("hi", ["  ", ""])).toBe("<transcript>hi</transcript>");
    expect(buildCleanupUserMessage("hi", [" a ", "", "b"])).toBe(
      "<vocabulary>a, b</vocabulary>\n<transcript>hi</transcript>",
    );
  });

  it("computes max_tokens", () => {
    expect(maxTokens("")).toBe(64);
    expect(maxTokens("a")).toBe(66);
    expect(maxTokens("abc")).toBe(66);
    expect(maxTokens("abcd")).toBe(68);
    // Code points, not UTF-16 units: 3 astral chars are one estimated token.
    expect(maxTokens("ééé")).toBe(66);
    expect(maxTokens("😀😀😀")).toBe(66);
    // 2 × 2016 + 64 = 4096 exactly; one more token is capped.
    expect(maxTokens("x".repeat(6048))).toBe(4096);
    expect(maxTokens("x".repeat(6051))).toBe(4096);
    expect(maxTokens("x".repeat(100_000))).toBe(4096);
  });
});
