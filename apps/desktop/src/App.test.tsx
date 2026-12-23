import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Settings } from "@openwispr/core-ts";
import App, { NOT_IN_TAURI } from "./App";
import type { ModelDto, ModelProgress, SettingsSnapshot } from "./api";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const invokeMock = vi.mocked(invoke);
const listenMock = vi.mocked(listen);

const DEFAULTS: Settings = {
  version: 1,
  hotkey: "Ctrl+Shift+Space",
  activationMode: "hold",
  inputDevice: null,
  maxRecordingSeconds: 300,
  stt: {
    engine: "local",
    localModel: "base.en",
    language: "en",
    cloudModel: "gpt-4o-mini-transcribe",
  },
  cleanup: {
    mode: "rules",
    provider: "anthropic",
    anthropicModel: "claude-haiku-5-5",
    openaiModel: "gpt-6-luna",
    timeoutMs: 4000,
  },
  dictionary: { vocabulary: [], replacements: [] },
  insertion: { method: "paste", restoreClipboard: true, restoreDelayMs: 150, appendTrailingSpace: true },
  history: { enabled: true, maxEntries: 500 },
};

const model = (id: string, extra: Partial<ModelDto> = {}): ModelDto => ({
  id,
  sizeBytes: 147_964_211,
  languages: id.endsWith(".en") ? ["en"] : ["*"],
  englishOnly: id.endsWith(".en"),
  recommended: true,
  installed: true,
  downloading: false,
  ...extra,
});

type Handler = (args: Record<string, unknown>) => unknown;

/** Fake backend: the saved document plus per-command handlers. */
let saved: Settings;
let handlers: Record<string, Handler>;
const listeners = new Map<string, (event: { payload: unknown }) => void>();

const snapshot = (): SettingsSnapshot => ({ settings: saved, warning: null });

function calls(command: string) {
  return invokeMock.mock.calls.filter(([cmd]) => cmd === command).map(([, args]) => args);
}

function emit(event: string, payload: unknown) {
  const listener = listeners.get(event);
  if (!listener) throw new Error(`nothing listens to ${event}`);
  act(() => listener({ payload }));
}

beforeEach(() => {
  saved = structuredClone(DEFAULTS);
  listeners.clear();
  handlers = {
    get_settings: () => snapshot(),
    update_settings: ({ settings }) => {
      const next = structuredClone(settings as Settings);
      // Mirrors Settings::validate: English-only models force English.
      if (/\.en($|-)/.test(next.stt.localModel)) next.stt.language = "en";
      saved = next;
      return snapshot();
    },
    set_hotkey: ({ accelerator }) => {
      saved = { ...saved, hotkey: accelerator as string };
      return snapshot();
    },
    suspend_hotkey: () => undefined,
    resume_hotkey: () => undefined,
    list_input_devices: () => ["USB Mic"],
    list_models: () => [model("base.en"), model("base")],
  };
  invokeMock.mockReset();
  invokeMock.mockImplementation(async (command: string, args?: unknown) => {
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected command ${command}`);
    return handler((args ?? {}) as Record<string, unknown>);
  });
  listenMock.mockReset();
  listenMock.mockImplementation(async (event, handler) => {
    listeners.set(event, handler as (event: { payload: unknown }) => void);
    return () => listeners.delete(event);
  });
});

async function renderApp() {
  const user = userEvent.setup();
  render(<App />);
  await screen.findByLabelText("Hotkey");
  return user;
}

describe("outside Tauri", () => {
  it("shows a notice and every tab without calling the settings commands", async () => {
    const user = userEvent.setup();
    render(<App inTauri={false} />);

    expect(screen.getByRole("alert")).toHaveTextContent(NOT_IN_TAURI);
    const tabs = screen.getAllByRole("tab").map((tab) => tab.textContent);
    expect(tabs).toEqual(["General", "Transcription", "Cleanup", "Dictionary", "API Keys", "History"]);
    await user.click(screen.getByRole("tab", { name: "History" }));
    expect(screen.getByRole("tab", { name: "History" })).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByText("Loading settings…")).toBeNull();

    expect(calls("get_settings")).toEqual([]);
    expect(listeners.has("settings://changed")).toBe(false);
  });
});

describe("settings round-trip", () => {
  it("loads the settings and saves each change through update_settings", async () => {
    const user = await renderApp();
    expect(screen.getByLabelText("Hotkey")).toHaveValue("Ctrl+Shift+Space");
    expect(screen.getByLabelText(/Hold to talk/)).toBeChecked();

    await user.click(screen.getByLabelText(/^Toggle/));
    expect(calls("update_settings").at(-1)).toEqual({
      settings: { ...DEFAULTS, activationMode: "toggle" },
    });
    expect(screen.getByLabelText(/^Toggle/)).toBeChecked();

    await user.click(screen.getByRole("tab", { name: "Cleanup" }));
    expect(screen.getByLabelText("Provider")).toBeDisabled();
    await user.click(screen.getByLabelText(/^LLM/));
    await user.selectOptions(screen.getByLabelText("Provider"), "openai");
    expect(screen.getByLabelText("OpenAI model")).toHaveValue("gpt-6-luna");

    const timeout = screen.getByLabelText("Timeout (ms)");
    await user.clear(timeout);
    await user.type(timeout, "2500{Enter}");
    await waitFor(() =>
      expect(saved.cleanup).toEqual({
        ...DEFAULTS.cleanup,
        mode: "llm",
        provider: "openai",
        timeoutMs: 2500,
      }),
    );
    expect(saved.activationMode).toBe("toggle");
  });

  it("shows the normalized document the backend saved", async () => {
    saved = { ...saved, stt: { ...saved.stt, localModel: "base", language: "de" } };
    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "Transcription" }));
    expect(screen.getByLabelText("Spoken language")).toBeEnabled();
    expect(screen.getByLabelText("Spoken language")).toHaveValue("de");

    const baseEn = screen.getByRole("listitem", { name: "base.en" });
    await user.click(within(baseEn).getByRole("button", { name: "Use" }));
    await waitFor(() => expect(screen.getByLabelText("Spoken language")).toBeDisabled());
    expect(screen.getByLabelText("Spoken language")).toHaveValue("en");
    expect(screen.getByText(/base\.en is English-only/)).toBeInTheDocument();
  });

  it("reports a failed save and goes back to the saved settings", async () => {
    handlers.update_settings = () => {
      throw "Couldn't save the settings: disk full";
    };
    const user = await renderApp();
    await user.click(screen.getByLabelText(/^Toggle/));
    expect(await screen.findByRole("alert")).toHaveTextContent("disk full");
    await waitFor(() => expect(screen.getByLabelText(/Hold to talk/)).toBeChecked());
  });

  it("shows the startup warning", async () => {
    handlers.get_settings = () => ({ settings: saved, warning: "settings.json was corrupt" });
    await renderApp();
    expect(screen.getByRole("status")).toHaveTextContent("settings.json was corrupt");
  });

  it("refreshes when the tray changes a setting", async () => {
    await renderApp();
    emit("settings://changed", {
      settings: { ...saved, activationMode: "toggle" },
      warning: null,
    });
    expect(screen.getByLabelText(/^Toggle/)).toBeChecked();
  });
});

describe("Dictionary, API Keys and History tabs", () => {
  it("saves vocabulary and replacement rules through update_settings", async () => {
    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "Dictionary" }));

    await user.type(screen.getByLabelText("New term"), " OpenWispr {Enter}");
    await waitFor(() => expect(saved.dictionary.vocabulary).toEqual(["OpenWispr"]));
    await user.type(screen.getByLabelText("New term"), "Tauri{Enter}");
    await waitFor(() => expect(saved.dictionary.vocabulary).toEqual(["OpenWispr", "Tauri"]));
    await user.type(screen.getByLabelText("New term"), "Tauri{Enter}");
    expect(screen.getByRole("alert")).toHaveTextContent("already in the vocabulary");

    await user.type(screen.getByLabelText("Replace"), "open whisper");
    await user.type(screen.getByLabelText("with"), "OpenWisper");
    await user.click(screen.getByRole("button", { name: "Add rule" }));
    // Same phrase in another case: replaces the rule instead of adding one.
    await user.type(screen.getByLabelText("Replace"), "Open Whisper");
    await user.type(screen.getByLabelText("with"), "OpenWispr{Enter}");
    await waitFor(() =>
      expect(saved.dictionary.replacements).toEqual([{ from: "Open Whisper", to: "OpenWispr" }]),
    );

    await user.click(screen.getByRole("button", { name: "Remove OpenWispr" }));
    await waitFor(() => expect(saved.dictionary.vocabulary).toEqual(["Tauri"]));
    await user.click(screen.getByRole("button", { name: "Remove the rule for Open Whisper" }));
    await waitFor(() => expect(saved.dictionary.replacements).toEqual([]));
    expect(saved.activationMode).toBe("hold");
  });

  it("shows API key status for both providers", async () => {
    handlers.has_api_key = ({ provider }) => provider === "anthropic";
    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "API Keys" }));
    await waitFor(() =>
      expect(screen.getByRole("status", { name: "Anthropic key status" })).toHaveTextContent(
        "Key set",
      ),
    );
    expect(screen.getByRole("status", { name: "OpenAI key status" })).toHaveTextContent("Not set");
  });

  it("turns history off through update_settings", async () => {
    handlers.get_history = () => [];
    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "History" }));
    expect(await screen.findByText("No dictations yet.")).toBeInTheDocument();
    await user.click(screen.getByRole("checkbox", { name: /Save dictation history/ }));
    await waitFor(() => expect(saved.history).toEqual({ enabled: false, maxEntries: 500 }));
    expect(screen.getByRole("checkbox", { name: /Save dictation history/ })).not.toBeChecked();
  });
});

describe("HotkeyRecorder", () => {
  it("suspends while capturing, saves with set_hotkey and resumes on cancel", async () => {
    const user = await renderApp();
    const field = screen.getByLabelText("Hotkey");

    await user.click(field);
    expect(calls("suspend_hotkey")).toHaveLength(1);

    fireEvent.keyDown(field, { code: "ControlLeft", key: "Control", ctrlKey: true });
    expect(field).toHaveValue("Ctrl+…");
    fireEvent.keyDown(field, { code: "KeyK", key: "k", ctrlKey: true, altKey: true });
    expect(field).toHaveValue("Ctrl+Alt+K");

    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(calls("set_hotkey")).toEqual([{ accelerator: "Ctrl+Alt+K" }]);
    await waitFor(() => expect(field).toHaveValue("Ctrl+Alt+K"));
    // Focus moved to Save inside the recorder: no extra resume.
    expect(calls("resume_hotkey")).toHaveLength(0);

    await user.click(field);
    expect(calls("suspend_hotkey")).toHaveLength(2);
    fireEvent.keyDown(field, { code: "Escape", key: "Escape" });
    await waitFor(() => expect(calls("resume_hotkey")).toHaveLength(1));
    expect(field).toHaveValue("Ctrl+Alt+K");
  });

  it("shows a conflict, keeps the old hotkey and resumes on blur", async () => {
    handlers.set_hotkey = () => {
      throw "Couldn't register Ctrl+Alt+K. Another app is probably using it; choose a different combination.";
    };
    const user = await renderApp();
    const field = screen.getByLabelText("Hotkey");

    await user.click(field);
    fireEvent.keyDown(field, { code: "KeyK", key: "k", ctrlKey: true, altKey: true });
    await user.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Another app is probably using it");
    expect(calls("resume_hotkey")).toHaveLength(0);

    await user.click(document.body);
    await waitFor(() => expect(calls("resume_hotkey")).toHaveLength(1));
    expect(field).toHaveValue("Ctrl+Shift+Space");
    expect(saved.hotkey).toBe("Ctrl+Shift+Space");
  });

  it("requires a modifier", async () => {
    const user = await renderApp();
    const field = screen.getByLabelText("Hotkey");
    await user.click(field);
    fireEvent.keyDown(field, { code: "KeyK", key: "k" });
    expect(screen.getByRole("alert")).toHaveTextContent("Add a modifier");
    expect(screen.getByRole("button", { name: "Save" })).toBeDisabled();
  });
});

describe("ModelList", () => {
  it("prompts for base.en on first run and shows download progress", async () => {
    handlers.list_models = () => [
      model("base.en", { installed: false }),
      model("base", { installed: false }),
    ];
    let finish: (dto: ModelDto) => void = () => {};
    handlers.download_model = () => new Promise<ModelDto>((resolve) => (finish = resolve));

    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "Transcription" }));
    const prompt = await screen.findByRole("region", { name: "Download a model" });
    await user.click(within(prompt).getByRole("button", { name: "Download base.en" }));
    expect(calls("download_model")).toEqual([{ id: "base.en" }]);

    const progress: ModelProgress = { id: "base.en", downloaded: 50, total: 200 };
    emit("model://progress", progress);
    const bars = screen.getAllByRole("progressbar", { name: "Downloading base.en" });
    expect(bars[0]).toHaveAttribute("value", "50");
    expect(screen.getAllByText("25%").length).toBeGreaterThan(0);

    act(() => finish(model("base.en")));
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Download a model" })).not.toBeInTheDocument(),
    );
    expect(screen.getByRole("listitem", { name: "base.en" })).toHaveTextContent("Installed");
  });

  it("deletes a model and reports a failed download", async () => {
    handlers.list_models = () => [model("base.en"), model("small", { installed: false })];
    handlers.delete_model = ({ id }) => model(id as string, { installed: false });
    handlers.download_model = () => {
      throw "The download of small failed its checksum and was deleted.";
    };

    const user = await renderApp();
    await user.click(screen.getByRole("tab", { name: "Transcription" }));
    await user.click(await screen.findByRole("button", { name: "Delete base.en" }));
    expect(calls("delete_model")).toEqual([{ id: "base.en" }]);
    const baseEn = screen.getByRole("listitem", { name: "base.en" });
    await within(baseEn).findByRole("button", { name: "Download base.en" });
    // Nothing is installed any more, so the first-run prompt comes back.
    expect(screen.getByRole("region", { name: "Download a model" })).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Download small" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("failed its checksum");
  });
});
