// One BYO API key, stored in the OS credential store. The key is typed into
// an uncontrolled password input (so it never sits in React state or in the
// `value` attribute), sent once with `set_api_key`, and then cleared. After
// that the field shows only whether a key is set (`has_api_key`).

import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  deleteApiKey,
  errorMessage,
  hasApiKey,
  setApiKey,
  type ApiKeyProvider,
} from "../api";

interface Props {
  provider: ApiKeyProvider;
  /** Provider name, e.g. "OpenAI". */
  label: string;
  /** What the key is used for. */
  description?: string;
}

export default function ApiKeyField({ provider, label, description }: Props) {
  /** `null` until `has_api_key` answers (or when it failed). */
  const [isSet, setIsSet] = useState<boolean | null>(null);
  const [hasDraft, setHasDraft] = useState(false);
  const [busy, setBusy] = useState(false);
  // Shows the credential store error (e.g. keyring `NoDefaultStore`) as is.
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const id = `api-key-${provider}`;

  useEffect(() => {
    let active = true;
    hasApiKey(provider)
      .then((set) => active && setIsSet(set))
      .catch((err: unknown) => active && setError(errorMessage(err)));
    return () => {
      active = false;
    };
  }, [provider]);

  const clearInput = () => {
    if (inputRef.current) inputRef.current.value = "";
    setHasDraft(false);
  };

  const save = async (event: FormEvent) => {
    event.preventDefault();
    const key = inputRef.current?.value.trim() ?? "";
    if (!key) return;
    setBusy(true);
    setError(null);
    try {
      await setApiKey(provider, key);
      clearInput();
      setIsSet(await hasApiKey(provider));
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await deleteApiKey(provider);
      setIsSet(false);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const status = isSet === null ? "Checking…" : isSet ? "Key set" : "Not set";

  return (
    <fieldset aria-label={`${label} API key`}>
      <legend>{label}</legend>
      {description && <p className="hint">{description}</p>}
      <p>
        <span role="status" aria-label={`${label} key status`}>
          {error && isSet === null ? "Unknown" : status}
        </span>{" "}
        {isSet && (
          <button type="button" onClick={() => void remove()} disabled={busy}>
            Remove
          </button>
        )}
      </p>
      <form onSubmit={(event) => void save(event)}>
        <label htmlFor={id}>{isSet ? `Replace the ${label} key` : `${label} key`}</label>
        <input
          ref={inputRef}
          id={id}
          type="password"
          autoComplete="off"
          spellCheck={false}
          onChange={(event) => setHasDraft(event.target.value.trim() !== "")}
        />{" "}
        <button type="submit" disabled={!hasDraft || busy}>
          Save
        </button>
      </form>
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </fieldset>
  );
}
