import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { DEFAULT_CLEANUP_TIMEOUT_MS } from "@openwispr/core-ts";
import { ConfigError, cleanupAvailable, loadConfig, type Env } from "./config";

const TOKEN = "test-access-token";
const OPENAI = "sk-test-openai";
const ANTHROPIC = "sk-ant-test";

const REQUIRED: Env = { OPENWISPR_ACCESS_TOKEN: TOKEN, OPENAI_API_KEY: OPENAI };

function load(extra: Env = {}) {
  return loadConfig({ ...REQUIRED, ...extra });
}

function failure(env: Env): ConfigError {
  try {
    loadConfig(env);
  } catch (err) {
    expect(err).toBeInstanceOf(ConfigError);
    return err as ConfigError;
  }
  throw new Error("expected loadConfig to throw");
}

/** The spec's "Required Environment Variables", in order. */
const SPEC_VARIABLES = [
  "OPENWISPR_ACCESS_TOKEN",
  "OPENAI_API_KEY",
  "ANTHROPIC_API_KEY",
  "CLEANUP_PROVIDER",
  "OPENAI_STT_MODEL",
  "CLEANUP_MODEL",
  "CLEANUP_TIMEOUT_MS",
  "ALLOWED_ORIGINS",
  "PORT",
  "MAX_AUDIO_BYTES",
  "RATE_LIMIT_PER_MIN",
  "TRUST_PROXY",
];

describe("required variables", () => {
  it.each([
    ["no access token", { OPENAI_API_KEY: OPENAI }, "OPENWISPR_ACCESS_TOKEN"],
    ["blank access token", { ...REQUIRED, OPENWISPR_ACCESS_TOKEN: "  " }, "OPENWISPR_ACCESS_TOKEN"],
    ["no OpenAI key", { OPENWISPR_ACCESS_TOKEN: TOKEN }, "OPENAI_API_KEY"],
    ["no OpenAI key even with Anthropic", { OPENWISPR_ACCESS_TOKEN: TOKEN, ANTHROPIC_API_KEY: ANTHROPIC }, "OPENAI_API_KEY"],
    ["blank OpenAI key", { ...REQUIRED, OPENAI_API_KEY: "" }, "OPENAI_API_KEY"],
    ["empty env", {}, "OPENWISPR_ACCESS_TOKEN"],
  ])("refuses to start with %s", (_name, env, variable) => {
    expect(failure(env).message).toContain(variable);
  });

  it("trims secrets", () => {
    const config = loadConfig({ OPENWISPR_ACCESS_TOKEN: ` ${TOKEN}\n`, OPENAI_API_KEY: `${OPENAI} ` });
    expect(config.accessToken).toBe(TOKEN);
    expect(config.openaiApiKey).toBe(OPENAI);
  });

  it.each(["OPENWISPR_ACCESS_TOKEN", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"])(
    "rejects a %s that can't go in a header, without echoing it",
    (name) => {
      const secret = "sk-secret value";
      const err = failure({ ...REQUIRED, [name]: secret });
      expect(err.message).toContain(name);
      expect(err.message).not.toContain("secret");
    },
  );
});

describe("defaults", () => {
  it("applies every default with only the required variables", () => {
    expect(load()).toEqual({
      port: 8787,
      accessToken: TOKEN,
      openaiApiKey: OPENAI,
      sttModel: "gpt-4o-mini-transcribe",
      cleanup: { provider: "openai", apiKey: OPENAI, model: "gpt-6-luna", timeoutMs: 4000 },
      maxAudioBytes: 26_214_400,
      rateLimitPerMin: 30,
      allowedOrigins: ["http://localhost:5173"],
      trustProxy: false,
    });
    expect(DEFAULT_CLEANUP_TIMEOUT_MS).toBe(4000);
  });

  it("treats blank optional values as unset", () => {
    const blanks = Object.fromEntries(
      SPEC_VARIABLES.filter((name) => !(name in REQUIRED)).map((name) => [name, " "]),
    );
    expect(load(blanks)).toEqual(load());
  });
});

describe("cleanup provider", () => {
  it("resolves to anthropic when only the Anthropic key is extra", () => {
    const config = load({ ANTHROPIC_API_KEY: ANTHROPIC });
    expect(config.cleanup).toEqual({
      provider: "anthropic",
      apiKey: ANTHROPIC,
      model: "claude-haiku-5-5",
      timeoutMs: 4000,
    });
    expect(cleanupAvailable(config)).toBe(true);
  });

  it("resolves to openai without an Anthropic key", () => {
    const config = load();
    expect(config.cleanup?.provider).toBe("openai");
    expect(config.cleanup?.apiKey).toBe(OPENAI);
    expect(cleanupAvailable(config)).toBe(true);
  });

  it("honors an explicit openai even when an Anthropic key is set", () => {
    const config = load({ CLEANUP_PROVIDER: "openai", ANTHROPIC_API_KEY: ANTHROPIC });
    expect(config.cleanup?.provider).toBe("openai");
    expect(config.cleanup?.apiKey).toBe(OPENAI);
  });

  it("uses an explicit anthropic with its key", () => {
    const config = load({ CLEANUP_PROVIDER: " Anthropic ", ANTHROPIC_API_KEY: ANTHROPIC });
    expect(config.cleanup?.provider).toBe("anthropic");
    expect(config.cleanup?.apiKey).toBe(ANTHROPIC);
  });

  it.each([undefined, "", "   "])(
    "refuses CLEANUP_PROVIDER=anthropic with ANTHROPIC_API_KEY=%j",
    (key) => {
      const err = failure({ ...REQUIRED, CLEANUP_PROVIDER: "anthropic", ANTHROPIC_API_KEY: key });
      expect(err.message).toContain("ANTHROPIC_API_KEY");
    },
  );

  it("turns cleanup off with none", () => {
    const config = load({ CLEANUP_PROVIDER: "none", ANTHROPIC_API_KEY: ANTHROPIC });
    expect(config.cleanup).toBeNull();
    expect(cleanupAvailable(config)).toBe(false);
  });

  it("rejects an unknown provider", () => {
    expect(failure({ ...REQUIRED, CLEANUP_PROVIDER: "gemini" }).message).toContain(
      "CLEANUP_PROVIDER",
    );
  });

  it("applies CLEANUP_MODEL and CLEANUP_TIMEOUT_MS overrides", () => {
    const config = load({ CLEANUP_MODEL: "gpt-custom", CLEANUP_TIMEOUT_MS: "2500" });
    expect(config.cleanup).toMatchObject({ model: "gpt-custom", timeoutMs: 2500 });
  });

  it("applies OPENAI_STT_MODEL", () => {
    expect(load({ OPENAI_STT_MODEL: "whisper-1" }).sttModel).toBe("whisper-1");
  });
});

describe("numbers", () => {
  it("parses overrides", () => {
    const config = load({ PORT: "9000", MAX_AUDIO_BYTES: "1024", RATE_LIMIT_PER_MIN: "5" });
    expect(config).toMatchObject({ port: 9000, maxAudioBytes: 1024, rateLimitPerMin: 5 });
  });

  it.each([
    ["PORT", "0"],
    ["PORT", "65536"],
    ["PORT", "http"],
    ["MAX_AUDIO_BYTES", "-1"],
    ["MAX_AUDIO_BYTES", "1e6"],
    ["RATE_LIMIT_PER_MIN", "1.5"],
    ["RATE_LIMIT_PER_MIN", "0"],
    ["CLEANUP_TIMEOUT_MS", "0x10"],
    ["CLEANUP_TIMEOUT_MS", "99999999999999999999"],
  ])("rejects %s=%s", (name, raw) => {
    expect(failure({ ...REQUIRED, [name]: raw }).message).toContain(name);
  });
});

describe("TRUST_PROXY", () => {
  it.each([
    ["1", true],
    ["true", true],
    ["0", false],
    ["false", false],
  ])("parses %s", (raw, expected) => {
    expect(load({ TRUST_PROXY: raw }).trustProxy).toBe(expected);
  });

  it("rejects anything else", () => {
    expect(failure({ ...REQUIRED, TRUST_PROXY: "yes" }).message).toContain("TRUST_PROXY");
  });
});

describe("ALLOWED_ORIGINS", () => {
  it("splits, trims, normalizes and de-duplicates", () => {
    const config = load({
      ALLOWED_ORIGINS: " https://Dictate.Example.com/ , http://localhost:5173,,https://dictate.example.com",
    });
    expect(config.allowedOrigins).toEqual(["https://dictate.example.com", "http://localhost:5173"]);
  });

  it("keeps a non-default port and drops a default one", () => {
    expect(load({ ALLOWED_ORIGINS: "http://a.test:8080,https://b.test:443" }).allowedOrigins).toEqual([
      "http://a.test:8080",
      "https://b.test",
    ]);
  });

  it("falls back to the default when only commas are given", () => {
    expect(load({ ALLOWED_ORIGINS: " , " }).allowedOrigins).toEqual(["http://localhost:5173"]);
  });

  it.each(["*", "localhost:5173", "ftp://files.test", "https://a.test/app", "https://a.test?x=1", "https://u:p@a.test"])(
    "rejects %s",
    (entry) => {
      expect(failure({ ...REQUIRED, ALLOWED_ORIGINS: entry }).message).toContain("ALLOWED_ORIGINS");
    },
  );
});

describe(".env.example", () => {
  const example = readFileSync(new URL("../.env.example", import.meta.url), "utf8");
  const entries = example
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("#"))
    .map((line) => {
      const eq = line.indexOf("=");
      return [line.slice(0, eq), line.slice(eq + 1)] as const;
    });

  it("lists every spec variable", () => {
    expect(entries.map(([name]) => name).sort()).toEqual([...SPEC_VARIABLES].sort());
  });

  it("holds no secrets", () => {
    const secrets = ["OPENWISPR_ACCESS_TOKEN", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"];
    for (const [name, raw] of entries) {
      if (secrets.includes(name)) expect(raw, name).toBe("");
    }
  });

  it("gives the defaults once the required keys are filled in", () => {
    const env = { ...Object.fromEntries(entries), ...REQUIRED };
    expect(loadConfig(env)).toEqual(load());
  });
});
