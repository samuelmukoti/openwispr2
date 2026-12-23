// Custom dictionary: vocabulary terms (preferred spellings for STT and
// cleanup) and replacement rules. Every change goes through `onChange`, which
// the App saves with `update_settings`.

import { useState, type FormEvent } from "react";
import type { Replacement, Settings } from "@openwispr/core-ts";

type Dictionary = Settings["dictionary"];

interface Props {
  dictionary: Dictionary;
  /** Applies an update to the latest saved dictionary. */
  onChange: (update: (dictionary: Dictionary) => Dictionary) => void;
}

const sameText = (a: string, b: string) => a.toLocaleLowerCase() === b.toLocaleLowerCase();

function Vocabulary({ terms, onChange }: { terms: string[]; onChange: Props["onChange"] }) {
  const [draft, setDraft] = useState("");
  const [error, setError] = useState<string | null>(null);

  const add = (event: FormEvent) => {
    event.preventDefault();
    const term = draft.trim();
    if (!term) return;
    if (terms.includes(term)) {
      setError(`"${term}" is already in the vocabulary.`);
      return;
    }
    setError(null);
    setDraft("");
    // Newest last: the STT prompt keeps the most recently added terms.
    onChange((d) => ({ ...d, vocabulary: [...d.vocabulary, term] }));
  };

  const remove = (term: string) =>
    onChange((d) => ({ ...d, vocabulary: d.vocabulary.filter((t) => t !== term) }));

  return (
    <fieldset>
      <legend>Vocabulary</legend>
      <p className="hint">
        Names and terms to spell exactly, such as product names or jargon. They are passed to the
        speech model and to LLM cleanup. Only the most recent terms (about 600 characters) reach the
        speech model.
      </p>
      {terms.length === 0 ? (
        <p>No terms yet.</p>
      ) : (
        <ul aria-label="Vocabulary terms">
          {terms.map((term) => (
            <li key={term}>
              {term}{" "}
              <button type="button" aria-label={`Remove ${term}`} onClick={() => remove(term)}>
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <form onSubmit={add}>
        <label htmlFor="vocabulary-term">New term</label>
        <input
          id="vocabulary-term"
          value={draft}
          onChange={(event) => {
            setDraft(event.target.value);
            setError(null);
          }}
        />{" "}
        <button type="submit" disabled={!draft.trim()}>
          Add term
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

function Replacements({ rules, onChange }: { rules: Replacement[]; onChange: Props["onChange"] }) {
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");

  const add = (event: FormEvent) => {
    event.preventDefault();
    const phrase = from.trim();
    if (!phrase) return;
    const rule: Replacement = { from: phrase, to: to.trim() };
    setFrom("");
    setTo("");
    // Matching is case-insensitive, so a rule for the same phrase replaces the old one.
    onChange((d) => {
      const index = d.replacements.findIndex((r) => sameText(r.from, phrase));
      const replacements =
        index === -1
          ? [...d.replacements, rule]
          : d.replacements.map((r, i) => (i === index ? rule : r));
      return { ...d, replacements };
    });
  };

  const remove = (index: number) =>
    onChange((d) => ({ ...d, replacements: d.replacements.filter((_, i) => i !== index) }));

  return (
    <fieldset>
      <legend>Replacements</legend>
      <p className="hint">
        Whole phrases, matched without regard to case. The replacement is inserted exactly as
        typed; leave it empty to remove the phrase.
      </p>
      {rules.length === 0 ? (
        <p>No replacements yet.</p>
      ) : (
        <ul aria-label="Replacement rules">
          {rules.map((rule, index) => (
            <li key={`${index}:${rule.from}`}>
              <q>{rule.from}</q> → {rule.to ? <q>{rule.to}</q> : <em>(removed)</em>}{" "}
              <button
                type="button"
                aria-label={`Remove the rule for ${rule.from}`}
                onClick={() => remove(index)}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <form onSubmit={add}>
        <label htmlFor="replacement-from">Replace</label>
        <input id="replacement-from" value={from} onChange={(event) => setFrom(event.target.value)} />{" "}
        <label htmlFor="replacement-to">with</label>
        <input id="replacement-to" value={to} onChange={(event) => setTo(event.target.value)} />{" "}
        <button type="submit" disabled={!from.trim()}>
          Add rule
        </button>
      </form>
    </fieldset>
  );
}

export default function DictionaryEditor({ dictionary, onChange }: Props) {
  return (
    <>
      <Vocabulary terms={dictionary.vocabulary} onChange={onChange} />
      <Replacements rules={dictionary.replacements} onChange={onChange} />
    </>
  );
}
