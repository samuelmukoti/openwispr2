// Settings and history window. Every change is saved right away through
// `update_settings`; the UI then shows the saved (normalized) document.

import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { CleanupMode, CleanupProvider, Settings } from "@openwispr/core-ts";
import {
  errorMessage,
  getSettings,
  listInputDevices,
  onSettingsChanged,
  testMicrophone,
  updateSettings,
  type MicLevel,
  type SettingsSnapshot,
} from "./api";
import ApiKeyField from "./components/ApiKeyField";
import DictionaryEditor from "./components/DictionaryEditor";
import HistoryList from "./components/HistoryList";
import HotkeyRecorder from "./components/HotkeyRecorder";
import ModelList, { useModels, type ModelsState } from "./components/ModelList";

const TABS = ["General", "Transcription", "Cleanup", "Dictionary", "API Keys", "History"] as const;
type Tab = (typeof TABS)[number];

type Patch = (update: (settings: Settings) => Settings) => void;
/** Commits a text field; returning `false` rejects the value. */
type Commit = (value: string) => boolean | void;

/** Mirrors `is_english_only_model` in `openwispr-core`. */
export const isEnglishOnlyModel = (id: string) => id.endsWith(".en") || id.includes(".en-");

const LANGUAGES: [code: string, label: string][] = [
  ["auto", "Detect automatically"],
  ["en", "English"],
  ["de", "German"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["it", "Italian"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["nl", "Dutch"],
  ["pl", "Polish"],
  ["pt", "Portuguese"],
  ["ru", "Russian"],
  ["sv", "Swedish"],
  ["tr", "Turkish"],
  ["uk", "Ukrainian"],
  ["zh", "Chinese"],
];

const PROVIDER_NAMES: Record<CleanupProvider, string> = {
  anthropic: "Anthropic",
  openai: "OpenAI",
};

/** Text input that commits on blur or Enter instead of on every keystroke. */
function CommitField({
  id,
  label,
  value,
  onCommit,
  type = "text",
  disabled = false,
}: {
  id: string;
  label: string;
  value: string;
  onCommit: Commit;
  type?: "text" | "number";
  disabled?: boolean;
}) {
  const [draft, setDraft] = useState(value);
  useEffect(() => setDraft(value), [value]);

  const commit = () => {
    const next = draft.trim();
    if (next === value) return;
    if (onCommit(next) === false) setDraft(value);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "Enter") commit();
    if (event.key === "Escape") setDraft(value);
  };

  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type={type}
        value={draft}
        disabled={disabled}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={onKeyDown}
      />
    </div>
  );
}

function Radio<T extends string>({
  name,
  value,
  current,
  onChange,
  children,
}: {
  name: string;
  value: T;
  current: T;
  onChange: (value: T) => void;
  children: ReactNode;
}) {
  return (
    <label className="radio">
      <input
        type="radio"
        name={name}
        value={value}
        checked={current === value}
        onChange={() => onChange(value)}
      />{" "}
      {children}
    </label>
  );
}

// ---------------------------------------------------------------------------
// General
// ---------------------------------------------------------------------------

function Microphone({ settings, patch }: { settings: Settings; patch: Patch }) {
  const [devices, setDevices] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [level, setLevel] = useState<MicLevel | null>(null);

  useEffect(() => {
    let active = true;
    listInputDevices()
      .then((names) => active && setDevices(names))
      .catch((err: unknown) => active && setError(errorMessage(err)));
    return () => {
      active = false;
    };
  }, []);

  const test = async () => {
    setTesting(true);
    setError(null);
    setLevel(null);
    try {
      setLevel(await testMicrophone(settings.inputDevice));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setTesting(false);
    }
  };

  const selected = settings.inputDevice;
  const missing = selected !== null && !devices.includes(selected);

  return (
    <fieldset>
      <legend>Microphone</legend>
      <label htmlFor="input-device">Input device</label>
      <select
        id="input-device"
        value={selected ?? ""}
        onChange={(event) => {
          const device = event.target.value || null;
          patch((s) => ({ ...s, inputDevice: device }));
        }}
      >
        <option value="">System default</option>
        {missing && <option value={selected}>{selected} (not connected)</option>}
        {devices.map((name) => (
          <option key={name} value={name}>
            {name}
          </option>
        ))}
      </select>{" "}
      <button type="button" onClick={() => void test()} disabled={testing}>
        {testing ? "Listening…" : "Test microphone"}
      </button>
      {level && (
        <p role="status">
          <meter aria-label="Microphone level" min={0} max={1} value={level.peak} /> Peak{" "}
          {Math.round(level.peak * 100)}%
          {level.peak < 0.02 && " — no sound detected. Check the device and its volume."}
        </p>
      )}
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </fieldset>
  );
}

function GeneralTab({
  settings,
  patch,
  onSnapshot,
}: {
  settings: Settings;
  patch: Patch;
  onSnapshot: (snapshot: SettingsSnapshot) => void;
}) {
  const setMode = (activationMode: Settings["activationMode"]) =>
    patch((s) => ({ ...s, activationMode }));
  return (
    <>
      <fieldset>
        <legend>Hotkey</legend>
        <HotkeyRecorder value={settings.hotkey} onSaved={onSnapshot} />
        <p className="hint">
          Ctrl+Shift+Space also types a non-breaking space in Microsoft Word, so pick another
          combination if you use Word. Esc cancels a recording only in toggle mode: in hold mode
          you are holding Ctrl+Shift, and Ctrl+Shift+Esc opens Task Manager.
        </p>
      </fieldset>
      <fieldset>
        <legend>Activation mode</legend>
        <Radio name="activation" value="hold" current={settings.activationMode} onChange={setMode}>
          Hold to talk (release to transcribe)
        </Radio>
        <Radio name="activation" value="toggle" current={settings.activationMode} onChange={setMode}>
          Toggle (press to start, press again to stop; Esc cancels)
        </Radio>
      </fieldset>
      <Microphone settings={settings} patch={patch} />
    </>
  );
}

// ---------------------------------------------------------------------------
// Transcription
// ---------------------------------------------------------------------------

function TranscriptionTab({
  settings,
  patch,
  models,
}: {
  settings: Settings;
  patch: Patch;
  models: ModelsState;
}) {
  const { stt } = settings;
  const setStt = (update: Partial<Settings["stt"]>) =>
    patch((s) => ({ ...s, stt: { ...s.stt, ...update } }));
  const englishOnly = isEnglishOnlyModel(stt.localModel);
  const known = LANGUAGES.some(([code]) => code === stt.language);

  return (
    <>
      <fieldset>
        <legend>Engine</legend>
        <Radio name="engine" value="local" current={stt.engine} onChange={(engine) => setStt({ engine })}>
          Local (Whisper on this computer)
        </Radio>
        <Radio name="engine" value="cloud" current={stt.engine} onChange={(engine) => setStt({ engine })}>
          Cloud (OpenAI, needs an API key)
        </Radio>
        {stt.engine === "cloud" && (
          <CommitField
            id="cloud-model"
            label="Cloud model"
            value={stt.cloudModel}
            onCommit={(cloudModel) => {
              if (!cloudModel) return false;
              setStt({ cloudModel });
            }}
          />
        )}
      </fieldset>
      <fieldset>
        <legend>Local models</legend>
        <ModelList
          state={models}
          selectedId={stt.localModel}
          onSelect={(localModel) => setStt({ localModel })}
        />
      </fieldset>
      <fieldset>
        <legend>Language</legend>
        <label htmlFor="language">Spoken language</label>
        <select
          id="language"
          aria-describedby="language-hint"
          value={englishOnly ? "en" : stt.language}
          disabled={englishOnly}
          onChange={(event) => setStt({ language: event.target.value })}
        >
          {!known && <option value={stt.language}>{stt.language}</option>}
          {LANGUAGES.map(([code, label]) => (
            <option key={code} value={code}>
              {label} ({code})
            </option>
          ))}
        </select>
        {englishOnly && (
          <p id="language-hint" className="hint">
            {stt.localModel} is English-only, so the language is fixed to English. Choose a
            multilingual model to change it.
          </p>
        )}
      </fieldset>
    </>
  );
}

// ---------------------------------------------------------------------------
// Cleanup
// ---------------------------------------------------------------------------

function CleanupTab({
  settings,
  patch,
  onError,
}: {
  settings: Settings;
  patch: Patch;
  onError: (message: string) => void;
}) {
  const { cleanup } = settings;
  const setCleanup = (update: Partial<Settings["cleanup"]>) =>
    patch((s) => ({ ...s, cleanup: { ...s.cleanup, ...update } }));
  const setMode = (mode: CleanupMode) => setCleanup({ mode });
  const modelKey = cleanup.provider === "anthropic" ? "anthropicModel" : "openaiModel";

  return (
    <>
      <fieldset>
        <legend>Cleanup mode</legend>
        <Radio name="cleanup-mode" value="raw" current={cleanup.mode} onChange={setMode}>
          Raw (transcript as is, plus your dictionary)
        </Radio>
        <Radio name="cleanup-mode" value="rules" current={cleanup.mode} onChange={setMode}>
          Rules (remove fillers, fix spacing and capitalization; offline)
        </Radio>
        <Radio name="cleanup-mode" value="llm" current={cleanup.mode} onChange={setMode}>
          LLM (rules, then an AI pass; falls back to rules on timeout or error)
        </Radio>
      </fieldset>
      <fieldset disabled={cleanup.mode !== "llm"}>
        <legend>LLM</legend>
        <label htmlFor="provider">Provider</label>
        <select
          id="provider"
          value={cleanup.provider}
          onChange={(event) => setCleanup({ provider: event.target.value as CleanupProvider })}
        >
          {Object.entries(PROVIDER_NAMES).map(([id, name]) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </select>
        <CommitField
          key={modelKey}
          id="cleanup-model"
          label={`${PROVIDER_NAMES[cleanup.provider]} model`}
          value={cleanup[modelKey]}
          onCommit={(model) => {
            if (!model) return false;
            setCleanup({ [modelKey]: model });
          }}
        />
        <CommitField
          id="cleanup-timeout"
          label="Timeout (ms)"
          type="number"
          value={String(cleanup.timeoutMs)}
          onCommit={(raw) => {
            const timeoutMs = Number(raw);
            if (!Number.isInteger(timeoutMs) || timeoutMs < 1) {
              onError("The cleanup timeout must be a whole number of milliseconds (at least 1).");
              return false;
            }
            setCleanup({ timeoutMs });
          }}
        />
      </fieldset>
    </>
  );
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

/** Shown instead of a raw IPC error when the page is opened in a plain browser (the Vite dev server). */
export const NOT_IN_TAURI =
  "Not running in Tauri: settings can't be loaded here. Start the app with: npm run tauri -w @openwispr/desktop -- dev";

export interface AppProps {
  /** `false` when there is no Tauri IPC bridge; the app then skips every command. */
  inTauri?: boolean;
}

export default function App({ inTauri = true }: AppProps) {
  const [tab, setTab] = useState<Tab>("General");
  const [settings, setSettings] = useState<Settings | null>(null);
  const [warning, setWarning] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(inTauri ? null : NOT_IN_TAURI);
  const latest = useRef<Settings | null>(null);
  const saveSeq = useRef(0);
  const models = useModels();

  const apply = useCallback((snapshot: SettingsSnapshot) => {
    latest.current = snapshot.settings;
    setSettings(snapshot.settings);
    setWarning(snapshot.warning);
  }, []);

  useEffect(() => {
    if (!inTauri) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    getSettings()
      .then((snapshot) => active && apply(snapshot))
      .catch((err: unknown) => active && setError(errorMessage(err)));
    onSettingsChanged((snapshot) => {
      saveSeq.current += 1; // a newer document than any save in flight
      apply(snapshot);
    })
      .then((fn) => {
        if (active) unlisten = fn;
        else fn();
      })
      .catch((err: unknown) => active && setError(errorMessage(err)));
    return () => {
      active = false;
      unlisten?.();
    };
  }, [apply, inTauri]);

  const save = async (next: Settings) => {
    const seq = ++saveSeq.current;
    latest.current = next;
    setSettings(next);
    setError(null);
    try {
      const snapshot = await updateSettings(next);
      if (seq === saveSeq.current) apply(snapshot);
    } catch (err) {
      if (seq !== saveSeq.current) return;
      setError(errorMessage(err));
      // Show what is actually saved.
      try {
        apply(await getSettings());
      } catch {
        // Keep the optimistic document; the error above is already shown.
      }
    }
  };

  const patch: Patch = (update) => {
    if (latest.current) void save(update(latest.current));
  };

  const onHotkeySaved = (snapshot: SettingsSnapshot) => {
    saveSeq.current += 1;
    setError(null);
    apply(snapshot);
  };

  let panel: ReactNode;
  if (!settings) {
    panel = error ? null : <p>Loading settings…</p>;
  } else if (tab === "General") {
    panel = <GeneralTab settings={settings} patch={patch} onSnapshot={onHotkeySaved} />;
  } else if (tab === "Transcription") {
    panel = <TranscriptionTab settings={settings} patch={patch} models={models} />;
  } else if (tab === "Cleanup") {
    panel = <CleanupTab settings={settings} patch={patch} onError={setError} />;
  } else if (tab === "Dictionary") {
    panel = (
      <DictionaryEditor
        dictionary={settings.dictionary}
        onChange={(update) => patch((s) => ({ ...s, dictionary: update(s.dictionary) }))}
      />
    );
  } else if (tab === "API Keys") {
    panel = (
      <>
        <p className="hint">
          Keys are stored in Windows Credential Manager and never shown again after you save them.
        </p>
        <ApiKeyField
          provider="openai"
          label="OpenAI"
          description="Used for cloud transcription and OpenAI cleanup."
        />
        <ApiKeyField provider="anthropic" label="Anthropic" description="Used for Anthropic cleanup." />
      </>
    );
  } else {
    panel = (
      <HistoryList
        enabled={settings.history.enabled}
        onEnabledChange={(enabled) => patch((s) => ({ ...s, history: { ...s.history, enabled } }))}
      />
    );
  }

  return (
    <main>
      <h1>OpenWispr</h1>
      {warning && (
        <p role="status" className="warning">
          {warning}
        </p>
      )}
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      <nav role="tablist" aria-label="Settings sections">
        {TABS.map((name) => (
          <button
            key={name}
            type="button"
            role="tab"
            id={`tab-${name}`}
            aria-selected={tab === name}
            aria-controls="panel"
            onClick={() => setTab(name)}
          >
            {name}
          </button>
        ))}
      </nav>
      <section id="panel" role="tabpanel" aria-labelledby={`tab-${tab}`}>
        {panel}
      </section>
    </main>
  );
}
