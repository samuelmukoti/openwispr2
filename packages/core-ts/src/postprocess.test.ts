import { describe, expect, it } from "vitest";
import { FILLER_WORDS, POSTPROCESS_VECTORS, postprocess, removeFillers } from "./index";

const rulesMode = (text: string) => postprocess(text, { removeFillers: true, replacements: [] });

describe("postprocess conformance vectors", () => {
  it("has at least 25 cases", () => {
    expect(POSTPROCESS_VECTORS.length).toBeGreaterThanOrEqual(25);
  });

  it.each(POSTPROCESS_VECTORS.map((v) => [v.name, v] as const))("%s", (_name, v) => {
    expect(postprocess(v.input, v.options)).toBe(v.expected);
  });
});

// Same cases as the unit tests in crates/openwispr-core/src/postprocess.rs.
describe("postprocess", () => {
  it("loads the filler list", () => {
    expect(FILLER_WORDS).toContain("um");
    expect(FILLER_WORDS.every((w) => w.length > 0)).toBe(true);
  });

  it("handles the worked example", () => {
    expect(rulesMode("um so I think, uh, we should go")).toBe("So I think we should go");
  });

  it("returns text unchanged when there is no filler", () => {
    expect(removeFillers("hello world.")).toBe("hello world.");
  });

  it("does not insert a mark before punctuation", () => {
    expect(rulesMode("Hi. um. ok")).toBe("Hi.. ok");
  });

  it("skips a leading digit when capitalizing", () => {
    expect(rulesMode("um 3 apples")).toBe("3 apples");
  });

  it("preserves newlines around fillers", () => {
    expect(rulesMode("line one.\num line two")).toBe("line one.\nLine two");
  });

  it("does not merge words around an artifact", () => {
    expect(rulesMode("hello[Music]there")).toBe("hello there");
  });

  it("allows upper-case expansion", () => {
    expect(rulesMode("um ßtraße")).toBe("SStraße");
  });

  it("uses Unicode word boundaries for fillers", () => {
    expect(rulesMode("Muséum créer")).toBe("Muséum créer");
  });
});
