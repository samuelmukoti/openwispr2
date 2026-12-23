import { describe, expect, it } from "vitest";
import {
  Replacer,
  VOCABULARY_PROMPT_MAX_CHARS,
  applyReplacements,
  vocabularyPrompt,
  type Replacement,
} from "./index";

// Same cases as the unit tests in crates/openwispr-core/src/dictionary.rs.
const rules = (pairs: [string, string][]): Replacement[] =>
  pairs.map(([from, to]) => ({ from, to }));

const charLen = (s: string) => [...s].length;

describe("applyReplacements", () => {
  it("longest phrase wins regardless of rule order", () => {
    const r = rules([
      ["new york", "New York"],
      ["new york city", "NYC"],
    ]);
    expect(applyReplacements("I love new york city and new york", r)).toBe(
      "I love NYC and New York",
    );
  });

  it("handles an overlapping prefix collision", () => {
    const r = rules([
      ["ai", "AI"],
      ["ai agent", "AI-Agent"],
    ]);
    expect(applyReplacements("an ai agent and ai", r)).toBe("an AI-Agent and AI");
  });

  it("lets the earlier rule win for equal-length duplicates", () => {
    const r = rules([
      ["gpt", "GPT"],
      ["GPT", "gpt-x"],
    ]);
    expect(applyReplacements("use gpt", r)).toBe("use GPT");
  });

  it("does not re-match output", () => {
    const r = rules([
      ["js", "JavaScript"],
      ["javascript", "JS"],
    ]);
    expect(applyReplacements("js and javascript", r)).toBe("JavaScript and JS");
  });

  it("does not expand output containing another from", () => {
    const r = rules([
      ["a", "a b"],
      ["b", "c"],
    ]);
    expect(applyReplacements("a b", r)).toBe("a b c");
  });

  it("emits to verbatim without group expansion", () => {
    const r = rules([["my price", "$1.99 ${0} $$"]]);
    expect(applyReplacements("my price", r)).toBe("$1.99 ${0} $$");
  });

  it("matches whole phrases case-insensitively with Unicode", () => {
    const r = rules([
      ["naïve bayes", "Naive Bayes"],
      ["fé", "FÉ"],
    ]);
    expect(applyReplacements("NAÏVE BAYES café fé", r)).toBe("Naive Bayes café FÉ");
  });

  it("escapes metacharacters and matches non-word edges", () => {
    const r = rules([
      ["node.js", "Node.js"],
      ["c++", "C++"],
      [".net", ".NET"],
    ]);
    expect(applyReplacements("nodexjs node.js c++ code, x.net .net c++x", r)).toBe(
      "nodexjs Node.js C++ code, x.net .NET c++x",
    );
  });

  it("escapes every regex syntax character", () => {
    const r = rules([["a-b/c\\d^e$f|g{1}[h](i)?*", "ok"]]);
    expect(applyReplacements("x a-b/c\\d^e$f|g{1}[h](i)?* y", r)).toBe("x ok y");
  });

  it("collapses whitespace in from and ignores empty from", () => {
    const r = rules([
      ["  open   whisper ", "OpenWispr"],
      ["   ", "X"],
      ["", "Y"],
    ]);
    expect(applyReplacements("open whisper ok", r)).toBe("OpenWispr ok");
    expect(
      new Replacer(
        rules([
          ["", "Y"],
          [" ", "Z"],
        ]),
      ).isEmpty(),
    ).toBe(true);
  });

  it("returns text unchanged with no rules", () => {
    expect(applyReplacements("hello", [])).toBe("hello");
  });
});

describe("vocabularyPrompt", () => {
  it("joins terms and skips empty ones", () => {
    expect(vocabularyPrompt(["OpenWispr", "  ", " Tauri "])).toBe("OpenWispr, Tauri");
    expect(vocabularyPrompt([])).toBeUndefined();
    expect(vocabularyPrompt(["", " "])).toBeUndefined();
  });

  it("is bounded and keeps the newest terms", () => {
    // 100 terms "t000".."t099": each 4 chars + 2 separator.
    const terms = Array.from({ length: 100 }, (_, i) => `t${String(i).padStart(3, "0")}`);
    const prompt = vocabularyPrompt(terms);
    expect(prompt).toBeDefined();
    // 100 * 4 + 99 * 2 = 598 fits exactly; add one more and the oldest goes.
    expect(charLen(prompt!)).toBe(598);
    const more = vocabularyPrompt([...terms, "t100"])!;
    expect(charLen(more)).toBeLessThanOrEqual(VOCABULARY_PROMPT_MAX_CHARS);
    expect(more.startsWith("t001, ")).toBe(true);
    expect(more.endsWith(", t100")).toBe(true);
    expect(more).not.toContain("t000");
  });

  it("counts code points, not UTF-16 units", () => {
    const term = "é".repeat(300);
    expect(vocabularyPrompt([term, term])).toBe(term);
    // 300 astral code points are 600 UTF-16 units but still fit once.
    const astral = "😀".repeat(300);
    expect(vocabularyPrompt([astral, astral])).toBe(astral);
  });

  it("drops older terms once one does not fit", () => {
    const big = "x".repeat(590);
    // "new" (3) + ", " + big (590) = 595; ", older" would make it 602.
    expect(vocabularyPrompt(["older", big, "new"])).toBe(`${big}, new`);
    // A newest term that alone exceeds the bound ends the scan.
    expect(vocabularyPrompt(["a", "y".repeat(601)])).toBeUndefined();
  });
});
