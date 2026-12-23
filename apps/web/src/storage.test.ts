import { beforeEach, describe, expect, it } from "vitest";
import {
  DEFAULT_DICTIONARY,
  DEFAULT_SETTINGS,
  type HistoryEntry,
  STORAGE_KEYS,
  appendHistory,
  clearAccessToken,
  clearHistory,
  deleteHistoryEntry,
  getAccessToken,
  loadDictionary,
  loadHistory,
  loadSettings,
  saveDictionary,
  saveSettings,
  setAccessToken,
} from "./storage";

function entry(n: number): HistoryEntry {
  return {
    id: `id-${n}`,
    timestamp: 1_700_000_000_000 + n,
    text: `Text ${n}.`,
    rawText: `text ${n}`,
    engine: "cloud",
    durationMs: 1000 + n,
    outcome: { kind: "inserted" },
  };
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

describe("settings", () => {
  it("returns defaults when nothing is stored", () => {
    expect(loadSettings()).toEqual(DEFAULT_SETTINGS);
  });

  it("round-trips under a versioned key", () => {
    const settings = {
      language: "auto",
      cleanupMode: "llm" as const,
      history: { enabled: false, maxEntries: 20 },
    };
    saveSettings(settings);
    expect(localStorage.getItem(STORAGE_KEYS.settings)).not.toBeNull();
    expect(STORAGE_KEYS.settings).toMatch(/\.v\d+$/);
    expect(loadSettings()).toEqual(settings);
  });

  it("replaces invalid fields with defaults and ignores unknown ones", () => {
    localStorage.setItem(
      STORAGE_KEYS.settings,
      JSON.stringify({ language: "de", cleanupMode: "bogus", history: { maxEntries: -1 }, extra: 1 }),
    );
    expect(loadSettings()).toEqual({ ...DEFAULT_SETTINGS, language: "de" });
  });

  it("backs up corrupt JSON and uses defaults", () => {
    localStorage.setItem(STORAGE_KEYS.settings, "{not json");
    expect(loadSettings()).toEqual(DEFAULT_SETTINGS);
    expect(localStorage.getItem(`${STORAGE_KEYS.settings}.corrupt`)).toBe("{not json");
    expect(localStorage.getItem(STORAGE_KEYS.settings)).toBeNull();
  });
});

describe("dictionary", () => {
  it("returns an empty dictionary when nothing is stored", () => {
    expect(loadDictionary()).toEqual(DEFAULT_DICTIONARY);
  });

  it("round-trips", () => {
    const dictionary = {
      vocabulary: ["OpenWispr", "Kubernetes"],
      replacements: [{ from: "open whisper", to: "OpenWispr" }],
    };
    saveDictionary(dictionary);
    expect(loadDictionary()).toEqual(dictionary);
  });

  it("drops malformed terms and rules", () => {
    localStorage.setItem(
      STORAGE_KEYS.dictionary,
      JSON.stringify({ vocabulary: ["ok", 3], replacements: [{ from: "a", to: "b" }, { from: "x" }] }),
    );
    expect(loadDictionary()).toEqual({ vocabulary: ["ok"], replacements: [{ from: "a", to: "b" }] });
  });
});

describe("history", () => {
  const enabled = { enabled: true, maxEntries: 3 };

  it("round-trips, newest first", () => {
    appendHistory(entry(1), enabled);
    appendHistory({ ...entry(2), outcome: { kind: "copiedOnly", reason: "no focus" } }, enabled);
    expect(loadHistory()).toEqual([
      { ...entry(2), outcome: { kind: "copiedOnly", reason: "no focus" } },
      entry(1),
    ]);
  });

  it("caps at maxEntries, dropping the oldest", () => {
    for (let n = 1; n <= 5; n++) appendHistory(entry(n), enabled);
    expect(loadHistory().map((e) => e.id)).toEqual(["id-5", "id-4", "id-3"]);
  });

  it("applies a lowered cap on the next append", () => {
    for (let n = 1; n <= 3; n++) appendHistory(entry(n), enabled);
    expect(appendHistory(entry(4), { enabled: true, maxEntries: 1 }).map((e) => e.id)).toEqual(["id-4"]);
  });

  it("writes nothing when disabled", () => {
    appendHistory(entry(1), { enabled: false, maxEntries: 3 });
    expect(localStorage.getItem(STORAGE_KEYS.history)).toBeNull();
    expect(loadHistory()).toEqual([]);
  });

  it("deletes one entry and clears all", () => {
    for (let n = 1; n <= 3; n++) appendHistory(entry(n), enabled);
    expect(deleteHistoryEntry("id-2").map((e) => e.id)).toEqual(["id-3", "id-1"]);
    clearHistory();
    expect(loadHistory()).toEqual([]);
  });

  it("drops malformed entries", () => {
    localStorage.setItem(STORAGE_KEYS.history, JSON.stringify([entry(1), { id: "bad" }, "x"]));
    expect(loadHistory()).toEqual([entry(1)]);
  });
});

describe("access token", () => {
  it("is kept in sessionStorage, not localStorage", () => {
    expect(getAccessToken()).toBeNull();
    setAccessToken("  secret-token  ");
    expect(getAccessToken()).toBe("secret-token");
    expect(sessionStorage.getItem(STORAGE_KEYS.accessToken)).toBe("secret-token");
    expect(localStorage.getItem(STORAGE_KEYS.accessToken)).toBeNull();
  });

  it("clears on an empty value or clearAccessToken", () => {
    setAccessToken("t");
    setAccessToken("   ");
    expect(getAccessToken()).toBeNull();
    setAccessToken("t");
    clearAccessToken();
    expect(getAccessToken()).toBeNull();
  });
});
