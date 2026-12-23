// Vocabulary (preferred spellings sent to STT and cleanup) and replacement
// rules (whole-phrase, case-insensitive `from` → verbatim `to`).

import { type FormEvent, useState } from "react";
import type { DictionarySettings } from "@openwispr/core-ts";

export interface DictionaryEditorProps {
  dictionary: DictionarySettings;
  onChange: (dictionary: DictionarySettings) => void;
}

const sameTerm = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();

export function DictionaryEditor({ dictionary, onChange }: DictionaryEditorProps) {
  const [term, setTerm] = useState("");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const { vocabulary, replacements } = dictionary;

  const termValue = term.trim();
  const termDuplicate = vocabulary.some((t) => sameTerm(t, termValue));
  const fromValue = from.trim();
  const ruleDuplicate = replacements.some((r) => sameTerm(r.from, fromValue));

  const addTerm = (event: FormEvent) => {
    event.preventDefault();
    if (termValue === "" || termDuplicate) return;
    onChange({ ...dictionary, vocabulary: [...vocabulary, termValue] });
    setTerm("");
  };

  const addRule = (event: FormEvent) => {
    event.preventDefault();
    if (fromValue === "" || ruleDuplicate) return;
    onChange({ ...dictionary, replacements: [...replacements, { from: fromValue, to }] });
    setFrom("");
    setTo("");
  };

  return (
    <section className="dictionary" aria-labelledby="dictionary-heading">
      <h2 id="dictionary-heading">Dictionary</h2>

      <h3>Vocabulary</h3>
      <ul aria-label="Vocabulary">
        {vocabulary.map((t, i) => (
          <li key={`${i}:${t}`}>
            {t}{" "}
            <button
              type="button"
              aria-label={`Remove ${t}`}
              onClick={() => onChange({ ...dictionary, vocabulary: vocabulary.filter((_, j) => j !== i) })}
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
      <form onSubmit={addTerm}>
        <input aria-label="New term" value={term} onChange={(e) => setTerm(e.target.value)} placeholder="e.g. Kubernetes" />
        <button type="submit" disabled={termValue === "" || termDuplicate}>
          Add term
        </button>
      </form>

      <h3>Replacements</h3>
      <ul aria-label="Replacements">
        {replacements.map((r, i) => (
          <li key={`${i}:${r.from}`}>
            “{r.from}” → “{r.to}”{" "}
            <button
              type="button"
              aria-label={`Remove replacement for ${r.from}`}
              onClick={() =>
                onChange({ ...dictionary, replacements: replacements.filter((_, j) => j !== i) })
              }
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
      <form onSubmit={addRule}>
        <input aria-label="Replace" value={from} onChange={(e) => setFrom(e.target.value)} placeholder="Heard as" />
        <input aria-label="With" value={to} onChange={(e) => setTo(e.target.value)} placeholder="Write as" />
        <button type="submit" disabled={fromValue === "" || ruleDuplicate}>
          Add replacement
        </button>
      </form>
    </section>
  );
}
