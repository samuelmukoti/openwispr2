// Cleanup mode, language, history and the server access token. The token
// field is write-only: the stored token is never put back into the input.

import { type FormEvent, useEffect, useRef, useState } from "react";
import type { CleanupMode } from "@openwispr/core-ts";
import type { WebSettings } from "../storage";

const CLEANUP_MODES: ReadonlyArray<{ value: CleanupMode; label: string }> = [
  { value: "raw", label: "Raw (transcript as is)" },
  { value: "rules", label: "Rules (remove fillers, fix spacing)" },
  { value: "llm", label: "LLM (rules, then AI cleanup via the server)" },
];

const LANGUAGES: ReadonlyArray<{ value: string; label: string }> = [
  { value: "auto", label: "Auto-detect" },
  { value: "en", label: "English" },
  { value: "de", label: "German" },
  { value: "es", label: "Spanish" },
  { value: "fr", label: "French" },
  { value: "it", label: "Italian" },
  { value: "ja", label: "Japanese" },
  { value: "ko", label: "Korean" },
  { value: "nl", label: "Dutch" },
  { value: "pl", label: "Polish" },
  { value: "pt", label: "Portuguese" },
  { value: "ru", label: "Russian" },
  { value: "uk", label: "Ukrainian" },
  { value: "zh", label: "Chinese" },
];

export interface SettingsPanelProps {
  settings: WebSettings;
  onChange: (settings: WebSettings) => void;
  hasToken: boolean;
  /** Set when a dictation needs a (new) token; shown above the token field. */
  tokenPrompt: string | null;
  onSaveToken: (token: string) => void;
  onClearToken: () => void;
}

export function SettingsPanel({
  settings,
  onChange,
  hasToken,
  tokenPrompt,
  onSaveToken,
  onClearToken,
}: SettingsPanelProps) {
  const [draftToken, setDraftToken] = useState("");
  const tokenInput = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (tokenPrompt) tokenInput.current?.focus();
  }, [tokenPrompt]);

  const languages = LANGUAGES.some((l) => l.value === settings.language)
    ? LANGUAGES
    : [...LANGUAGES, { value: settings.language, label: settings.language }];

  const saveToken = (event: FormEvent) => {
    event.preventDefault();
    if (draftToken.trim() === "") return;
    onSaveToken(draftToken);
    setDraftToken("");
  };

  return (
    <section className="settings" aria-labelledby="settings-heading">
      <h2 id="settings-heading">Settings</h2>

      <form className="settings__token" onSubmit={saveToken} aria-label="Access token">
        {tokenPrompt && (
          <p role="alert" className="settings__prompt">
            {tokenPrompt}
          </p>
        )}
        <label htmlFor="access-token">
          Server access token {hasToken ? "(set for this tab)" : "(not set)"}
        </label>
        <input
          id="access-token"
          ref={tokenInput}
          type="password"
          autoComplete="off"
          value={draftToken}
          onChange={(event) => setDraftToken(event.target.value)}
          placeholder={hasToken ? "Enter a new token to replace it" : "OPENWISPR_ACCESS_TOKEN"}
        />
        <button type="submit" disabled={draftToken.trim() === ""}>
          Save token
        </button>
        {hasToken && (
          <button type="button" onClick={onClearToken}>
            Forget token
          </button>
        )}
        <p className="settings__help">Kept in this tab only and forgotten when it closes.</p>
      </form>

      <fieldset>
        <legend>Cleanup</legend>
        {CLEANUP_MODES.map(({ value, label }) => (
          <label key={value} className="settings__radio">
            <input
              type="radio"
              name="cleanup-mode"
              value={value}
              checked={settings.cleanupMode === value}
              onChange={() => onChange({ ...settings, cleanupMode: value })}
            />
            {label}
          </label>
        ))}
      </fieldset>

      <label htmlFor="language">Language</label>
      <select
        id="language"
        value={settings.language}
        onChange={(event) => onChange({ ...settings, language: event.target.value })}
      >
        {languages.map(({ value, label }) => (
          <option key={value} value={value}>
            {label}
          </option>
        ))}
      </select>

      <label className="settings__checkbox">
        <input
          type="checkbox"
          checked={settings.history.enabled}
          onChange={(event) =>
            onChange({ ...settings, history: { ...settings.history, enabled: event.target.checked } })
          }
        />
        Keep history in this browser
      </label>
    </section>
  );
}
