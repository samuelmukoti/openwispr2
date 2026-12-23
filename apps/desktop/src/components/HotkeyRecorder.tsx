// Key-capture field for the dictation hotkey. While it has focus the global
// hotkey is suspended, so the combo reaches the webview instead of starting a
// dictation. Save registers the new combo (a conflict keeps the old one);
// leaving the field or Cancel re-registers the saved hotkey.

import { useRef, useState, type FocusEvent, type KeyboardEvent } from "react";
import {
  errorMessage,
  resumeHotkey,
  setHotkey,
  suspendHotkey,
  type SettingsSnapshot,
} from "../api";

interface Props {
  /** The saved hotkey. */
  value: string;
  onSaved: (snapshot: SettingsSnapshot) => void;
}

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "ShiftLeft",
  "ShiftRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
  "OSLeft",
  "OSRight",
]);

function modifiers(event: KeyboardEvent): string[] {
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  if (event.metaKey) parts.push("Super");
  return parts;
}

/** Accelerator key name for a `KeyboardEvent.code` (e.g. `KeyA` → `A`). */
function keyName(code: string): string {
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  return code;
}

const isFunctionKey = (key: string) => /^F([1-9]|1[0-9]|2[0-4])$/.test(key);

export default function HotkeyRecorder({ value, onSaved }: Props) {
  const [combo, setCombo] = useState<string | null>(null);
  const [partial, setPartial] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const suspended = useRef(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const suspend = async () => {
    if (suspended.current) return;
    suspended.current = true;
    try {
      await suspendHotkey();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const resume = async () => {
    if (!suspended.current) return;
    suspended.current = false;
    try {
      await resumeHotkey();
    } catch (err) {
      setError(errorMessage(err));
    }
  };

  const reset = () => {
    setCombo(null);
    setPartial("");
  };

  const cancel = async () => {
    reset();
    setError(null);
    await resume();
    inputRef.current?.blur();
  };

  const save = async () => {
    if (!combo) return;
    setSaving(true);
    setError(null);
    try {
      const snapshot = await setHotkey(combo);
      // set_hotkey ends the suspension.
      suspended.current = false;
      reset();
      onSaved(snapshot);
    } catch (err) {
      // Still suspended: the user can press another combo, and leaving the
      // field re-registers the saved one.
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const mods = modifiers(event);
    if (event.code === "Tab" && mods.length === 0) return; // keep keyboard navigation
    event.preventDefault();
    if (event.code === "Escape" && mods.length === 0) {
      void cancel();
      return;
    }
    if (MODIFIER_CODES.has(event.code)) {
      setPartial(mods.length ? `${mods.join("+")}+…` : "");
      return;
    }
    const key = keyName(event.code);
    if (mods.length === 0 && !isFunctionKey(key)) {
      setError("Add a modifier (Ctrl, Alt, Shift or Win) to the key.");
      return;
    }
    setError(null);
    setPartial("");
    setCombo([...mods, key].join("+"));
  };

  const onKeyUp = (event: KeyboardEvent<HTMLInputElement>) => {
    if (combo) return;
    const mods = modifiers(event);
    setPartial(mods.length ? `${mods.join("+")}+…` : "");
  };

  // Suspension spans the whole recorder (field and buttons), so moving focus
  // to Save doesn't re-register the old combo first.
  const onBlur = (event: FocusEvent<HTMLDivElement>) => {
    const next = event.relatedTarget;
    if (next instanceof Node && event.currentTarget.contains(next)) return;
    reset();
    void resume();
  };

  const shown = combo ?? (partial || value);

  return (
    <div className="hotkey-recorder" onBlur={onBlur}>
      <input
        ref={inputRef}
        id="hotkey"
        aria-label="Hotkey"
        aria-describedby="hotkey-help"
        readOnly
        value={shown}
        placeholder="Press a key combination"
        onFocus={() => void suspend()}
        onKeyDown={onKeyDown}
        onKeyUp={onKeyUp}
      />
      <button type="button" onClick={() => void save()} disabled={!combo || saving}>
        Save
      </button>
      <button type="button" onClick={() => void cancel()} disabled={saving}>
        Cancel
      </button>
      <p id="hotkey-help" className="hint">
        Click the field and press the new combination. The current hotkey is paused while the field
        has focus.
      </p>
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </div>
  );
}
